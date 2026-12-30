//! Tells the user on the desktop what has happened to their MRs, see [`run`].
//!
//! Whoever polls a host only leaves the news here. They are shown on a thread of their own, because
//! the program for that can hang.
//!
//! Nothing is told twice: an attempt that fails is not repeated. The news of a poll are lost when
//! the service is killed before it has shown them, and `workpot mrs` still has them.

use crate::protocol::{NotificationStatus, notification_state};
use crate::scheduler::{Background, LONGEST_WAIT, Mailbox};
use crate::server::Shared;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
use workpot_core::domain::config::{RemoteHost, RemoteProvider};
use workpot_core::domain::merge_request::MergeRequestInfo;
use workpot_core::infra::desktop::{Notification, Notifier, NotifierError};
use workpot_core::printable_line;
use workpot_core::services::merge_requests::{HostRefresh, MergeRequestChange};

/// More news from one poll become one summary.
const MOST_FROM_ONE_POLL: usize = 3;

/// What is left when the service stops gets this long. More would hold up whoever stops it.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// Desktops cut long texts on their own, but not all of them.
const MAX_TITLE_CHARS: usize = 120;
const MAX_NAME_CHARS: usize = 80;

#[derive(Default)]
pub(crate) struct Notifications {
    mail: Mailbox<Vec<Notification>>,
    /// Nothing arrives after that.
    closed_at: OnceLock<Instant>,
    last: Mutex<Last>,
}

/// How the last attempt went.
#[derive(Default)]
enum Last {
    #[default]
    None,
    Shown,
    Failed(String),
}

impl Notifications {
    pub(crate) fn tell(&self, host: &str, refresh: &HostRefresh) {
        let mut news = notifications(host, refresh);
        if !news.is_empty() {
            self.mail.post(|mail| mail.append(&mut news));
        }
    }

    /// Show what has arrived, if that is quick, and end.
    pub(crate) fn close(&self) {
        self.closed_at.get_or_init(Instant::now);
        self.mail.post(|_| {});
    }

    pub(crate) fn describe(&self, is_enabled: bool) -> NotificationStatus {
        let (state, error) = match &*self.last() {
            _ if !is_enabled => (notification_state::OFF, None),
            Last::None => (notification_state::PENDING, None),
            Last::Shown => (notification_state::OK, None),
            Last::Failed(reason) => (notification_state::FAILED, Some(reason.clone())),
        };
        NotificationStatus {
            state: state.to_string(),
            error,
        }
    }

    fn last(&self) -> MutexGuard<'_, Last> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_closed(&self) -> bool {
        self.closed_at.get().is_some()
    }

    fn has_time(&self) -> bool {
        self.closed_at
            .get()
            .is_none_or(|closed_at| closed_at.elapsed() < LAST_WORDS)
    }

    fn show(&self, notifier: &dyn Notifier, news: Vec<Notification>) {
        let mut left = news.len();
        for notification in news {
            if !self.has_time() {
                log::info!("the service stops; {left} notifications were not shown");
                return;
            }
            left -= 1;
            let outcome = notifier.show(&notification, &|| self.has_time());
            // Each of the others could take as long, and more news would pile up.
            let is_hanging = matches!(outcome, Err(NotifierError::TimedOut(_)));
            self.note(outcome);
            if is_hanging {
                log::debug!("{left} more notifications are left out");
                return;
            }
        }
    }

    fn note(&self, outcome: Result<(), NotifierError>) {
        let mut last = self.last();
        let had_failed = matches!(*last, Last::Failed(_));
        *last = match outcome {
            Ok(()) => {
                if had_failed {
                    log::info!("notifications can be shown again");
                }
                Last::Shown
            }
            Err(e) => {
                let level = if had_failed || self.is_closed() {
                    log::Level::Debug
                } else {
                    log::Level::Warn
                };
                log::log!(level, "cannot show a notification: {e}");
                Last::Failed(e.to_string())
            }
        };
    }
}

/// Show news as they arrive, until [`Notifications::close`].
pub(crate) fn run(shared: &Weak<Shared>, background: &Background) {
    let notifications = &background.notifications;
    loop {
        // Before the mail, or the last of it could be left there.
        let is_closed = notifications.is_closed();
        let wait = if is_closed {
            Duration::ZERO
        } else {
            LONGEST_WAIT
        };
        let news = notifications.mail.wait(wait);
        if news.is_empty() {
            if is_closed || shared.strong_count() == 0 {
                return;
            }
            continue;
        }
        // Lets go of the catalog before the program runs.
        if let Some(notifier) = shared.upgrade().and_then(|shared| notifier(&shared)) {
            notifications.show(&*notifier, news);
        }
    }
}

/// `None` when the user does not want to be told. The news are then dropped, not kept for later.
fn notifier(shared: &Shared) -> Option<Arc<dyn Notifier>> {
    let is_enabled = match shared.state().config() {
        Ok(config) => config.notifications.enabled,
        Err(e) => {
            log::error!("cannot read the configuration: {e}");
            false
        }
    };
    shared.notifier.clone().filter(|_| is_enabled)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum News {
    Approved,
    PipelineFailed,
    ReviewRequested,
}

impl News {
    const ALL: [Self; 3] = [Self::Approved, Self::PipelineFailed, Self::ReviewRequested];

    /// What of a change concerns the user. MRs that a bot updates dependencies with never do.
    fn of(change: &MergeRequestChange) -> impl Iterator<Item = Self> {
        let info = &change.merge_request;
        let is_silent = info.is_from_dependency_bot();
        let is_own = info.roles.author || info.roles.assignee;
        let (is_reviewer, news) = (info.roles.reviewer, change.news);
        Self::ALL.into_iter().filter(move |kind| {
            !is_silent
                && match kind {
                    Self::Approved => is_own && news.approved,
                    Self::PipelineFailed => is_own && news.pipeline_failed,
                    Self::ReviewRequested => is_reviewer && news.review_requested,
                }
        })
    }

    /// Where the user sees what has happened.
    fn page(self, info: &MergeRequestInfo) -> String {
        match self {
            Self::Approved | Self::ReviewRequested => info.web_url.clone(),
            Self::PipelineFailed => info.pipeline_page(),
        }
    }
}

impl fmt::Display for News {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Approved => "Approved",
            Self::PipelineFailed => "Pipeline failed",
            Self::ReviewRequested => "Review requested",
        })
    }
}

fn notifications(host: &str, refresh: &HostRefresh) -> Vec<Notification> {
    if refresh.is_baseline {
        return Vec::new();
    }
    let news: Vec<(News, &MergeRequestInfo)> = refresh
        .changes
        .iter()
        .flat_map(|change| News::of(change).map(|kind| (kind, &change.merge_request)))
        .collect();
    if news.len() > MOST_FROM_ONE_POLL {
        return vec![summary(host, &news)];
    }
    news.into_iter()
        .map(|(kind, info)| Notification {
            title: format!("{kind}: {}", info.reference()),
            body: format!(
                "{} ({})",
                shorten(&info.title, MAX_TITLE_CHARS),
                shorten(&info.target_project.path, MAX_NAME_CHARS)
            ),
            url: Some(kind.page(info)),
        })
        .collect()
}

fn summary(host: &str, news: &[(News, &MergeRequestInfo)]) -> Notification {
    let count = |kind: News| news.iter().filter(|(other, _)| *other == kind).count();
    let counts: Vec<String> = News::ALL
        .into_iter()
        .map(|kind| (kind, count(kind)))
        .filter(|(_, count)| *count > 0)
        .map(|(kind, count)| format!("{kind}: {count}"))
        .collect();
    Notification {
        title: format!(
            "{} changes on {}",
            news.len(),
            shorten(host, MAX_NAME_CHARS)
        ),
        body: format!("{}. See workpot mrs", counts.join(", ")),
        url: news.first().map(|(_, info)| list_page(&info.host)),
    }
}

/// Where the host lists the open MRs of the user.
fn list_page(host: &RemoteHost) -> String {
    let path = match host.provider {
        RemoteProvider::Gitlab => "dashboard/merge_requests",
        RemoteProvider::Github => "pulls",
    };
    format!("https://{}/{path}", host.host)
}

/// Text from a host, on one line and safe to show.
fn shorten(text: &str, max_chars: usize) -> String {
    let line = printable_line(text);
    if line.chars().count() <= max_chars {
        return line;
    }
    let start: String = line.chars().take(max_chars - 1).collect();
    format!("{}…", start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_a_host_is_one_short_line_without_control_characters() {
        assert_eq!(shorten(" a\n\u{1b}[31mb\t\u{202e}c ", 5), "a b c");
        assert_eq!(shorten("éééé", 4), "éééé");
        assert_eq!(shorten("ééé éé", 5), "ééé…");
    }
}
