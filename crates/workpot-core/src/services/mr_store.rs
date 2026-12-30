//! Reads and writes the tables `merge_requests` and `mr_hosts`.
//!
//! Everything in an MR is written by other people, so values only go in as parameters.

use crate::domain::config::{RemoteHost, RemoteProvider};
use crate::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestKey, MergeRequestState, MergeStatus,
    PipelineState, ProjectRef, ReviewState, Roles,
};
use crate::error::Result;
use crate::infra::remote_provider::RemoteErrorKind;
use crate::services::merge_requests::{HostRecord, LastKnown, StoredMergeRequest};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use serde_json::Value;
use std::borrow::Cow;

/// Marks a value of the host that Workpot does not know, so that it is not taken for one of the
/// names below.
const OTHER: &str = "other:";

/// The text for a value in the database. A name that is not known here was written by a newer
/// version, and is read as `Other`.
trait StoredName: Sized {
    fn name(&self) -> Cow<'static, str>;
    fn from_name(name: &str) -> Self;
}

macro_rules! stored_names {
    ($kind:ident: $($variant:ident = $name:literal),+ $(,)?) => {
        impl StoredName for $kind {
            fn name(&self) -> Cow<'static, str> {
                match self {
                    $(Self::$variant => $name.into(),)+
                    Self::Other(raw) => format!("{OTHER}{raw}").into(),
                }
            }

            fn from_name(name: &str) -> Self {
                match name {
                    $($name => Self::$variant,)+
                    _ => Self::Other(name.strip_prefix(OTHER).unwrap_or(name).to_string()),
                }
            }
        }
    };
}

stored_names!(MergeRequestState:
    Open = "open", Merging = "merging", Merged = "merged", Closed = "closed");
stored_names!(ReviewState:
    Unreviewed = "unreviewed", Started = "started", Reviewed = "reviewed",
    RequestedChanges = "requested_changes", Approved = "approved", Unapproved = "unapproved");
stored_names!(PipelineState:
    Absent = "absent", InProgress = "in_progress", Success = "success", Failed = "failed",
    Canceled = "canceled", Skipped = "skipped", Manual = "manual");
stored_names!(MergeStatus:
    Mergeable = "mergeable", Checking = "checking", Draft = "draft", NotApproved = "not_approved",
    ChangesRequested = "changes_requested", OpenDiscussions = "open_discussions",
    PipelineMustSucceed = "pipeline_must_succeed", PipelineRunning = "pipeline_running",
    Conflicts = "conflicts", NeedsRebase = "needs_rebase", NotOpen = "not_open");

fn stored(value: Option<&impl StoredName>) -> Option<Cow<'static, str>> {
    value.map(StoredName::name)
}

fn read<T: StoredName>(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<T>> {
    let name: Option<String> = row.get(column)?;
    Ok(name.map(|name| T::from_name(&name)))
}

/// How a host is called in both tables.
pub(super) fn host_name(host: &RemoteHost) -> String {
    host.host.to_ascii_lowercase()
}

pub(super) fn save(conn: &Connection, merge_request: &StoredMergeRequest) -> Result<()> {
    let info = &merge_request.info;
    let key = info.key();
    let source = info.source_project.as_ref();
    let author = info.author.as_ref();
    let approval = &info.approval;
    conn.prepare_cached(
        "INSERT OR REPLACE INTO merge_requests (
           host, project_path, number, provider, project_url, title, web_url, state, draft,
           source_branch, target_branch, source_project_path, source_project_url, head_commit,
           author, author_is_bot, is_author, is_assignee, is_reviewer, own_review,
           approved, approvals_required, approvals_left, approved_by, changes_requested,
           pipeline, merge_status, conflicts, open_discussions,
           updated_at, merged_at, closed_at, fetched_at, dropped, ended_at, asked_at,
           last_approved, last_pipeline_failed, last_failed_commit, last_review_missing
         ) VALUES (
           :host, :project_path, :number, :provider, :project_url, :title, :web_url, :state, :draft,
           :source_branch, :target_branch, :source_project_path, :source_project_url, :head_commit,
           :author, :author_is_bot, :is_author, :is_assignee, :is_reviewer, :own_review,
           :approved, :approvals_required, :approvals_left, :approved_by, :changes_requested,
           :pipeline, :merge_status, :conflicts, :open_discussions,
           :updated_at, :merged_at, :closed_at, :fetched_at, :dropped, :ended_at, :asked_at,
           :last_approved, :last_pipeline_failed, :last_failed_commit, :last_review_missing
         )",
    )?
    .execute(named_params! {
        ":host": key.host,
        ":project_path": key.project,
        ":number": sql_number(key.number)?,
        ":provider": info.host.provider.as_str(),
        ":project_url": info.target_project.web_url,
        ":title": info.title,
        ":web_url": info.web_url,
        ":state": info.state.name(),
        ":draft": info.draft,
        ":source_branch": info.source_branch,
        ":target_branch": info.target_branch,
        ":source_project_path": source.map(|project| &project.path),
        ":source_project_url": source.and_then(|project| project.web_url.as_ref()),
        ":head_commit": info.head_commit,
        ":author": author.map(|author| &author.username),
        ":author_is_bot": author.and_then(|author| author.bot),
        ":is_author": info.roles.author,
        ":is_assignee": info.roles.assignee,
        ":is_reviewer": info.roles.reviewer,
        ":own_review": stored(info.own_review.as_ref()),
        ":approved": approval.approved,
        ":approvals_required": approval.required,
        ":approvals_left": approval.left,
        ":approved_by": approval.approved_by.clone().map(|people| Value::from(people).to_string()),
        ":changes_requested": info.changes_requested,
        ":pipeline": stored(info.pipeline.as_ref()),
        ":merge_status": stored(info.merge_status.as_ref()),
        ":conflicts": info.conflicts,
        ":open_discussions": info.open_discussions,
        ":updated_at": info.updated_at,
        ":merged_at": info.merged_at,
        ":closed_at": merge_request.closed_at,
        ":fetched_at": merge_request.fetched_at,
        ":dropped": merge_request.is_dropped,
        ":ended_at": merge_request.ended_at,
        ":asked_at": merge_request.asked_at,
        ":last_approved": merge_request.last_known.is_approved,
        ":last_pipeline_failed": merge_request.last_known.has_failed,
        ":last_failed_commit": merge_request.last_known.failed_commit,
        ":last_review_missing": merge_request.last_known.is_review_missing,
    })?;
    Ok(())
}

fn sql_number(number: u64) -> Result<i64> {
    i64::try_from(number).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)).into())
}

/// `None` for a row of a provider that this version does not know.
fn remote_host(row: &Row<'_>) -> rusqlite::Result<Option<RemoteHost>> {
    let provider: String = row.get("provider")?;
    let Some(provider) = RemoteProvider::parse(&provider) else {
        log::warn!("skipping what is stored for a host of an unknown provider");
        return Ok(None);
    };
    Ok(Some(RemoteHost {
        provider,
        host: row.get("host")?,
    }))
}

/// `None` for a row that this version cannot read.
fn merge_request(row: &Row<'_>) -> rusqlite::Result<Option<StoredMergeRequest>> {
    let Some(host) = remote_host(row)? else {
        return Ok(None);
    };
    let source_path: Option<String> = row.get("source_project_path")?;
    let source_url = row.get("source_project_url")?;
    let author: Option<String> = row.get("author")?;
    let author_is_bot = row.get("author_is_bot")?;
    let state: String = row.get("state")?;
    let number: i64 = row.get("number")?;
    let Ok(number) = u64::try_from(number) else {
        log::warn!("skipping a stored merge request with an impossible number");
        return Ok(None);
    };
    let info = MergeRequestInfo {
        host,
        target_project: ProjectRef {
            path: row.get("project_path")?,
            web_url: row.get("project_url")?,
        },
        number,
        title: row.get("title")?,
        web_url: row.get("web_url")?,
        state: MergeRequestState::from_name(&state),
        draft: row.get("draft")?,
        source_branch: row.get("source_branch")?,
        target_branch: row.get("target_branch")?,
        source_project: source_path.map(|path| ProjectRef {
            path,
            web_url: source_url,
        }),
        head_commit: row.get("head_commit")?,
        author: author.map(|username| Author {
            username,
            bot: author_is_bot,
        }),
        roles: Roles {
            author: row.get("is_author")?,
            assignee: row.get("is_assignee")?,
            reviewer: row.get("is_reviewer")?,
        },
        approval: Approval {
            approved: row.get("approved")?,
            required: row.get("approvals_required")?,
            left: row.get("approvals_left")?,
            approved_by: people(row.get("approved_by")?),
        },
        changes_requested: row.get("changes_requested")?,
        own_review: read(row, "own_review")?,
        pipeline: read(row, "pipeline")?,
        pipeline_url: None,
        merge_status: read(row, "merge_status")?,
        conflicts: row.get("conflicts")?,
        open_discussions: row.get("open_discussions")?,
        updated_at: row.get("updated_at")?,
        merged_at: row.get("merged_at")?,
    };
    Ok(Some(StoredMergeRequest {
        info,
        closed_at: row.get("closed_at")?,
        fetched_at: row.get("fetched_at")?,
        is_dropped: row.get("dropped")?,
        ended_at: row.get("ended_at")?,
        asked_at: row.get("asked_at")?,
        last_known: LastKnown {
            is_approved: row.get("last_approved")?,
            has_failed: row.get("last_pipeline_failed")?,
            failed_commit: row.get("last_failed_commit")?,
            is_review_missing: row.get("last_review_missing")?,
        },
    }))
}

fn people(json: Option<String>) -> Option<Vec<String>> {
    match serde_json::from_str(&json?) {
        Ok(people) => Some(people),
        Err(e) => {
            log::warn!("the stored approvals of a merge request cannot be read: {e}");
            None
        }
    }
}

/// In the order of host, project and number. `host` limits it to one, by its [`host_name`].
pub(super) fn list(conn: &Connection, host: Option<&str>) -> Result<Vec<StoredMergeRequest>> {
    let mut statement = conn.prepare_cached(
        "SELECT * FROM merge_requests WHERE ?1 IS NULL OR host = ?1
         ORDER BY host, project_path, number",
    )?;
    let rows = statement.query_map(params![host], merge_request)?;
    let found = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found.into_iter().flatten().collect())
}

pub(super) fn find(conn: &Connection, key: &MergeRequestKey) -> Result<Option<StoredMergeRequest>> {
    let found = conn
        .query_row(
            "SELECT * FROM merge_requests WHERE host = ?1 AND project_path = ?2 AND number = ?3",
            params![key.host, key.project, sql_number(key.number)?],
            merge_request,
        )
        .optional()?;
    Ok(found.flatten())
}

/// Delete what ended before one of these times.
pub(super) fn purge_ended(
    conn: &Connection,
    finished_before: i64,
    dropped_before: i64,
) -> Result<()> {
    conn.execute(
        "DELETE FROM merge_requests WHERE ended_at < CASE dropped WHEN 0 THEN ?1 ELSE ?2 END",
        params![finished_before, dropped_before],
    )?;
    Ok(())
}

pub(super) fn save_host(conn: &Connection, record: &HostRecord) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO mr_hosts (
           host, provider, user_name, last_success_at, incomplete, last_error, last_error_at,
           last_error_kind, next_attempt_at, was_complete
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            host_name(&record.host),
            record.host.provider.as_str(),
            record.user,
            record.last_success_at,
            record.incomplete,
            record.last_error,
            record.last_error_at,
            record.last_error_kind.map(RemoteErrorKind::as_str),
            record.next_attempt_at,
            record.was_complete,
        ],
    )?;
    Ok(())
}

pub(super) fn list_hosts(conn: &Connection) -> Result<Vec<HostRecord>> {
    let mut statement = conn.prepare_cached("SELECT * FROM mr_hosts ORDER BY host")?;
    let rows = statement.query_map([], host_record)?;
    let found = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found.into_iter().flatten().collect())
}

fn host_record(row: &Row<'_>) -> rusqlite::Result<Option<HostRecord>> {
    let Some(host) = remote_host(row)? else {
        return Ok(None);
    };
    let last_error_kind: Option<String> = row.get("last_error_kind")?;
    Ok(Some(HostRecord {
        host,
        user: row.get("user_name")?,
        last_success_at: row.get("last_success_at")?,
        incomplete: row.get("incomplete")?,
        last_error: row.get("last_error")?,
        last_error_at: row.get("last_error_at")?,
        last_error_kind: last_error_kind.as_deref().map(RemoteErrorKind::parse),
        next_attempt_at: row.get("next_attempt_at")?,
        was_complete: row.get("was_complete")?,
    }))
}

/// What is known about `host`; nothing but its name if it was never asked.
pub(super) fn find_host(conn: &Connection, host: &RemoteHost) -> Result<HostRecord> {
    let found = conn
        .query_row(
            "SELECT * FROM mr_hosts WHERE host = ?1",
            params![host_name(host)],
            host_record,
        )
        .optional()?;
    let mut record = found.flatten().unwrap_or_else(|| HostRecord::new(host));
    record.host = host.clone();
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Debug;

    fn check_round_trip<T: StoredName + PartialEq + Debug>(names: &[&str], other: fn(String) -> T) {
        for name in names {
            let value = T::from_name(name);
            assert_ne!(value, other((*name).into()), "{name} is not known");
            assert_eq!(value.name(), *name);
            // The host can use the same word for something that Workpot does not know.
            let raw = other((*name).into());
            assert_eq!(T::from_name(&raw.name()), raw);
        }
        for raw in ["BRAND_NEW", "", "other:x", "ünï 'code'"] {
            let value = other(raw.into());
            assert_eq!(T::from_name(&value.name()), value);
        }
        let from_a_newer_version = T::from_name("not_yet_known");
        assert_eq!(from_a_newer_version, other("not_yet_known".into()));
    }

    #[test]
    fn every_value_survives_the_database() {
        check_round_trip(
            &["open", "merging", "merged", "closed"],
            MergeRequestState::Other,
        );
        check_round_trip(
            &[
                "unreviewed",
                "started",
                "reviewed",
                "requested_changes",
                "approved",
                "unapproved",
            ],
            ReviewState::Other,
        );
        check_round_trip(
            &[
                "absent",
                "in_progress",
                "success",
                "failed",
                "canceled",
                "skipped",
                "manual",
            ],
            PipelineState::Other,
        );
        check_round_trip(
            &[
                "mergeable",
                "checking",
                "draft",
                "not_approved",
                "changes_requested",
                "open_discussions",
                "pipeline_must_succeed",
                "pipeline_running",
                "conflicts",
                "needs_rebase",
                "not_open",
            ],
            MergeStatus::Other,
        );
    }
}
