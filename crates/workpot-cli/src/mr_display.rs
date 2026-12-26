//! Text of `workpot mrs`, and of what other commands say about merge requests.
//!
//! Titles, names and branches are written by other people, so nothing of them reaches the terminal
//! as it is.

use crate::format_ago;
use std::path::Path;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use workpot_core::printable_line;
use workpot_service::protocol::{MergeRequest, MergeRequestHost, MergeRequestList, host_state};

/// Repo and checkout get no more than this on a terminal, so that a title has room at 80 columns.
const MAX_NAME: usize = 16;

/// A title is not cut to less than this, however narrow the terminal is.
const MIN_TITLE: usize = 20;

const GAP: &str = "  ";

const NOTHING: &str = "-";

const LOG_IN: &str = "\
No host to poll: neither `glab` nor `gh` has a login for a host of your repos.
Log in with `glab auth login --hostname <host>` (GitLab) or `gh auth login` (GitHub), then run
`workpot mrs --refresh`.
";

/// `width` is the one of the terminal. Without one, nothing is cut, for programs that read this.
pub fn format_merge_requests(list: &MergeRequestList, now: i64, width: Option<usize>) -> String {
    let (bots, people): (Vec<&MergeRequest>, Vec<&MergeRequest>) = list
        .merge_requests
        .iter()
        .partition(|merge_request| merge_request.is_from_dependency_bot);
    let has_host = list.hosts.iter().any(|host| !lacks_login(host));
    let mut parts = Vec::new();
    if !people.is_empty() {
        parts.push(format_table(&people, now, width));
    } else if has_host {
        parts.push("no open merge requests\n".to_string());
    }
    if !bots.is_empty() {
        let table = format_table(&bots, now, width);
        parts.push(format!("from dependency bots:\n{table}"));
    }
    let hosts: String = list
        .hosts
        .iter()
        .filter_map(|host| format_host(host, now))
        .map(|line| line + "\n")
        .collect();
    if !hosts.is_empty() {
        parts.push(hosts);
    }
    if !has_host {
        parts.push(LOG_IN.to_string());
    }
    parts.join("\n")
}

fn format_table(merge_requests: &[&MergeRequest], now: i64, width: Option<usize>) -> String {
    let rows: Vec<[String; 6]> = merge_requests
        .iter()
        .map(|merge_request| row(merge_request, now, width.is_some()))
        .collect();
    let mut widths = [0; 5];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = cell.width().max(*width);
        }
    }
    let before_title = widths.iter().map(|width| width + GAP.len()).sum::<usize>();
    let title_width = width.map(|width| width.saturating_sub(before_title).max(MIN_TITLE));
    rows.iter()
        .map(|[cells @ .., title]| {
            let title = title_width.map_or_else(|| title.clone(), |width| cut(title, width));
            let cells: String = cells
                .iter()
                .zip(widths)
                .map(|(cell, width)| {
                    let fill = " ".repeat(width - cell.width());
                    format!("{cell}{fill}{GAP}")
                })
                .collect();
            format!("{cells}{title}\n")
        })
        .collect()
}

/// The title comes last, because it is the only cell that can be long.
fn row(merge_request: &MergeRequest, now: i64, is_cut: bool) -> [String; 6] {
    let name = |text: &str| {
        let text = printable_line(text);
        if is_cut { cut(&text, MAX_NAME) } else { text }
    };
    let project = &merge_request.project;
    let checkout = merge_request.checkouts.first();
    [
        status_words(&merge_request.status),
        printable_line(&merge_request.reference),
        name(project.rsplit('/').next().unwrap_or(project)),
        checkout.map_or_else(
            || NOTHING.to_string(),
            |checkout| name(&folder_name(&checkout.path)),
        ),
        merge_request
            .updated_at
            .map_or_else(|| NOTHING.to_string(), |at| format_ago((now - at).max(0))),
        printable_line(&merge_request.title),
    ]
}

fn folder_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// `text` in at most `width` columns.
fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut left = width.saturating_sub(1);
    let start: String = text
        .chars()
        .take_while(|c| {
            let width = c.width().unwrap_or(0);
            let fits = width <= left;
            left = left.saturating_sub(width);
            fits
        })
        .collect();
    format!("{}…", start.trim_end())
}

/// A service of a newer version can have other ones.
fn status_words(status: &str) -> String {
    printable_line(status).replace('_', " ")
}

/// For a row of `workpot list`: `!12 needs you`.
pub fn format_reference(merge_request: &MergeRequest) -> String {
    let reference = printable_line(&merge_request.reference);
    format!("{reference} {}", status_words(&merge_request.status))
}

fn lacks_login(host: &MergeRequestHost) -> bool {
    [host_state::NO_LOGIN, host_state::CLI_MISSING].contains(&host.state.as_str())
}

/// Whether it may be no GitLab or GitHub at all, so that there is nothing to do about it.
fn is_unknown_server(host: &MergeRequestHost) -> bool {
    host.provider.is_none() && lacks_login(host)
}

/// `None` when there is nothing to say about it.
fn format_host(host: &MergeRequestHost, now: i64) -> Option<String> {
    if is_unknown_server(host) {
        return None;
    }
    let name = printable_line(&host.host);
    let cli = match host.provider.as_deref() {
        Some("gitlab") => "glab",
        _ => "gh",
    };
    let error = host.error.as_deref().map(printable_line);
    let what = match host.state.as_str() {
        host_state::OK => {
            let reason = printable_line(host.incomplete.as_deref()?);
            return Some(format!("{name}: merge requests can be missing: {reason}"));
        }
        host_state::PENDING if host.next_attempt_at.is_some() => {
            return Some(format!("{name}: not polled yet; try again in a moment"));
        }
        host_state::PENDING => {
            return Some(format!(
                "{name}: not polled yet; polling is off, so run `workpot mrs --refresh`"
            ));
        }
        host_state::NO_LOGIN => {
            format!(
                "{name}: no valid login; run `{cli} auth login --hostname {name}`, then `workpot mrs \
                 --refresh`"
            )
        }
        host_state::CLI_MISSING => format!(
            "{name}: `{cli}` was not found; install it, or link it into ~/.local/bin if only your \
             shell finds it"
        ),
        host_state::UNREACHABLE => format!("{name} cannot be reached"),
        host_state::RATE_LIMITED => {
            let next = host.next_attempt_at.map_or_else(String::new, |at| {
                format!(" and is not asked for {}", format_ago((at - now).max(0)))
            });
            format!("{name} limits the number of requests{next}")
        }
        _ => format!("{name}: {}", error.as_deref().unwrap_or("the poll failed")),
    };
    let age = host.last_success_at.map_or_else(
        || "it has not answered so far".to_string(),
        |at| {
            let age = format_ago((now - at).max(0));
            format!("its merge requests are from {age} ago")
        },
    );
    Some(format!("{what}; {age}"))
}

/// For `workpot status`: when the last poll went well, and why the last one did not.
pub fn format_last_poll(host: &MergeRequestHost, now: i64) -> Option<String> {
    if is_unknown_server(host) {
        return None;
    }
    let last = host.last_success_at.map_or_else(
        || "never".to_string(),
        |at| format!("{} ago", format_ago((now - at).max(0))),
    );
    let trouble = match host.state.as_str() {
        host_state::OK | host_state::PENDING => String::new(),
        host_state::NO_LOGIN => " (no valid login now)".to_string(),
        host_state::CLI_MISSING => " (its CLI was not found)".to_string(),
        host_state::UNREACHABLE => " (cannot be reached now)".to_string(),
        host_state::RATE_LIMITED => " (limits the number of requests now)".to_string(),
        other => format!(" ({} now)", status_words(other)),
    };
    let name = printable_line(&host.host);
    Some(format!(
        "last answer about merge requests from {name}: {last}{trouble}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use workpot_service::protocol::MergeRequestCheckout;

    const NOW: i64 = 1_000_000;

    fn host(state: &str) -> MergeRequestHost {
        MergeRequestHost {
            host: "git.example.com".into(),
            provider: Some("gitlab".into()),
            state: state.into(),
            last_success_at: Some(NOW - 7200),
            next_attempt_at: Some(NOW + 600),
            error: None,
            incomplete: None,
        }
    }

    fn merge_request(number: u64, title: &str) -> MergeRequest {
        MergeRequest {
            status: "needs_you".into(),
            reference: format!("!{number}"),
            title: title.into(),
            web_url: "https://git.example.com/acme/platform/api/-/merge_requests/1".into(),
            host: "git.example.com".into(),
            provider: "gitlab".into(),
            project: "acme/platform/api".into(),
            number,
            source_branch: "ABC-123-cache".into(),
            target_branch: Some("main".into()),
            author: Some("jane".into()),
            is_author: false,
            is_assignee: false,
            is_reviewer: true,
            is_from_dependency_bot: false,
            checkouts: Vec::new(),
            updated_at: Some(NOW - 3600),
            fetched_at: NOW,
        }
    }

    fn list(hosts: Vec<MergeRequestHost>, listed: Vec<MergeRequest>) -> MergeRequestList {
        MergeRequestList {
            hosts,
            merge_requests: listed,
        }
    }

    /// The text of a list with only this host.
    fn about(host: MergeRequestHost) -> String {
        format_merge_requests(&list(vec![host], Vec::new()), NOW, None)
    }

    #[test]
    fn columns_are_aligned_and_missing_facts_are_a_dash() {
        let mut checked_out = merge_request(7, "Add a cache");
        checked_out.checkouts = vec![MergeRequestCheckout {
            path: "/code/api-cache".into(),
            repo: None,
        }];
        let mut unknown = merge_request(123, "キャッシュ");
        unknown.status = "from_the_future".into();
        unknown.updated_at = None;

        let text = format_merge_requests(
            &list(vec![host(host_state::OK)], vec![checked_out, unknown]),
            NOW,
            None,
        );

        assert_eq!(
            text,
            "needs you        !7    api  api-cache  1h  Add a cache\n\
             from the future  !123  api  -          -   キャッシュ\n"
        );
    }

    #[test]
    fn rows_fit_into_a_terminal_and_are_whole_in_a_pipe() {
        let long = "A title that goes on and on 漢字漢字漢字 ".repeat(5);
        let mut wide = merge_request(12345, &long);
        wide.project = format!("acme/{}", "long-name-".repeat(5));
        wide.checkouts = vec![MergeRequestCheckout {
            path: format!("/code/{}", "long-folder-".repeat(5)).into(),
            repo: None,
        }];
        let list = list(vec![host(host_state::OK)], vec![wide]);

        for width in [80, 81, 120] {
            let text = format_merge_requests(&list, NOW, Some(width));
            let row = text.trim_end();
            assert!((width - 2..=width).contains(&row.width()), "{row}");
            assert!(row.ends_with('…'), "{row}");
        }
        // Too narrow for anything useful: some of the title is still there.
        let text = format_merge_requests(&list, NOW, Some(10));
        assert!(text.contains("A title that goes"), "{text}");

        let piped = format_merge_requests(&list, NOW, None);
        assert!(piped.contains(long.trim()) && !piped.contains('…'));
    }

    #[test]
    fn text_of_other_people_stays_in_its_cell() {
        let hostile = "a\nready  !1\u{1b}[2J\u{202e}\u{9b}b\tc";
        let mut listed = merge_request(1, hostile);
        listed.project = format!("acme/{hostile}");
        let mut away = host(host_state::FAILED);
        away.error = Some(hostile.into());

        let text = format_merge_requests(&list(vec![away], vec![listed]), NOW, None);

        assert_eq!(text.lines().count(), 3, "{text:?}");
        let is_hostile = |c: char| (c.is_control() && c != '\n') || c == '\u{202e}';
        assert!(!text.contains(is_hostile), "{text:?}");
    }

    #[test]
    fn each_trouble_with_a_host_has_a_line_that_helps() {
        for (state, expected) in [
            (host_state::UNREACHABLE, "cannot be reached;"),
            (host_state::RATE_LIMITED, "is not asked for 10m;"),
            (
                host_state::NO_LOGIN,
                "run `glab auth login --hostname git.example.com`, then",
            ),
            (host_state::CLI_MISSING, "`glab` was not found"),
            (host_state::FAILED, "the poll failed;"),
        ] {
            let text = about(host(state));
            assert!(text.contains(expected), "{text}");
            assert!(
                text.contains("its merge requests are from 2h ago\n"),
                "{text}"
            );
        }
        assert_eq!(about(host(host_state::OK)), "no open merge requests\n");

        let mut new = host(host_state::UNREACHABLE);
        new.last_success_at = None;
        assert!(about(new).contains("it has not answered so far"));
        let mut incomplete = host(host_state::OK);
        incomplete.incomplete = Some("too many".into());
        assert!(about(incomplete).contains("can be missing: too many"));
    }

    #[test]
    fn host_that_was_not_polled_yet_says_what_to_do() {
        let mut pending = host(host_state::PENDING);
        assert!(about(pending.clone()).contains("try again in a moment"));
        pending.next_attempt_at = None;
        assert!(about(pending).contains("polling is off"));
    }

    #[test]
    fn hint_to_log_in_comes_only_without_any_login() {
        let mut other = host(host_state::NO_LOGIN);
        other.host = "bitbucket.example.com".into();
        other.provider = None;

        let alone = about(other.clone());
        assert!(alone.contains("glab auth login --hostname"), "{alone}");
        assert!(!alone.contains("bitbucket"), "{alone}");
        assert_eq!(format_last_poll(&other, NOW), None);

        let both = list(vec![host(host_state::OK), other], Vec::new());
        let text = format_merge_requests(&both, NOW, None);
        assert_eq!(text, "no open merge requests\n");
    }

    #[test]
    fn last_poll_says_when_and_what_is_wrong_now() {
        let told = |host: &MergeRequestHost| {
            let line = format_last_poll(host, NOW).expect("a line");
            let start = "last answer about merge requests from git.example.com: ";
            line.strip_prefix(start).expect(&line).to_string()
        };
        assert_eq!(told(&host(host_state::OK)), "2h ago");
        for (state, trouble) in [
            (host_state::NO_LOGIN, "no valid login now"),
            (host_state::CLI_MISSING, "its CLI was not found"),
            (host_state::UNREACHABLE, "cannot be reached now"),
            (
                host_state::RATE_LIMITED,
                "limits the number of requests now",
            ),
            (host_state::FAILED, "failed now"),
        ] {
            assert_eq!(told(&host(state)), format!("2h ago ({trouble})"));
        }
        let mut new = host(host_state::PENDING);
        new.last_success_at = None;
        assert_eq!(told(&new), "never");
    }
}
