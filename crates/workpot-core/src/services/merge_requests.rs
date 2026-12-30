//! Keeps the MRs of the user as their hosts have told them last.
//!
//! [`refresh`] asks a host and stores its answer in one transaction. An open MR that is missing in
//! the answer is then looked up, one by one. No lock of the database is held while the network is
//! used. Which MRs are missing is found out again with each answer and not stored, so nothing is
//! left to repair when Workpot is stopped in between.

use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    Approval, MergeRequestInfo, MergeRequestKey, MergeRequestOutcome, MergeRequestState,
    MergeStatus, OpenMergeRequests, PipelineState, ReviewState, Roles,
};
use crate::error::{Result, WorkpotError};
use crate::infra::db::DbPool;
use crate::infra::remote_provider::{RemoteApi, RemoteError, RemoteErrorKind, Wanted};
use crate::services::git_state::unix_now_secs;
use crate::services::mr_matching::{self, Checkout};
use crate::services::mr_status::MrStatus;
use crate::services::mr_store;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};

const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;

/// MRs that are looked up after one answer. The others keep their row and come first next time.
pub const MAX_LOOKUPS: usize = 20;

/// An answer can stay incomplete for good, and an own MR dropped. These are not looked up each time.
const LOOKUP_PAUSE: i64 = 10 * MINUTE;

/// Longer than a worktree usually outlives its MR: `finish` has to know that it was merged.
const KEEP_FINISHED: i64 = 180 * DAY;

/// Long enough to know an MR again that comes back.
const KEEP_DROPPED: i64 = 30 * DAY;

/// An MR as it was stored last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMergeRequest {
    /// The host is in lower case.
    pub info: MergeRequestInfo,
    pub closed_at: Option<i64>,
    /// When the host was asked for the facts in `info`. Unix seconds, as all times here.
    pub fetched_at: i64,
    /// It no longer concerns the user, or is hidden from them.
    pub(super) is_dropped: bool,
    pub(super) ended_at: Option<i64>,
    pub(super) asked_at: Option<i64>,
    pub(super) last_known: LastKnown,
}

/// What an MR was when the host told that last. The facts in [`MergeRequestInfo`] go away when an
/// answer does not have them; these stay, so that nothing is news twice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LastKnown {
    /// `None` when that was never known.
    pub(super) is_approved: Option<bool>,
    /// Its pipeline. `None` when that was never known.
    pub(super) has_failed: Option<bool>,
    /// For which commit. `None` also when the host did not tell which.
    pub(super) failed_commit: Option<String>,
    /// The review of the user.
    pub(super) is_review_missing: bool,
}

impl LastKnown {
    /// With `info`, which can lack facts, from an answer that can have gaps.
    fn update(&mut self, info: &MergeRequestInfo, is_complete: bool) {
        self.is_approved = is_approved(info).or(self.is_approved);
        match &info.pipeline {
            None => {}
            Some(PipelineState::Failed) => {
                self.has_failed = Some(true);
                if info.head_commit.is_some() {
                    self.failed_commit.clone_from(&info.head_commit);
                }
            }
            Some(_) => {
                self.has_failed = Some(false);
                self.failed_commit = None;
            }
        }
        match &info.own_review {
            Some(review) => self.is_review_missing = review.is_missing(),
            None if is_complete && !info.roles.reviewer => self.is_review_missing = false,
            None => {}
        }
    }
}

impl StoredMergeRequest {
    /// `None` when it is merged or closed, or does not concern the user any more.
    pub fn status(&self) -> Option<MrStatus> {
        if self.is_dropped {
            return None;
        }
        MrStatus::of(&self.info)
    }

    fn is_open(&self) -> bool {
        self.status().is_some()
    }

    fn end(&mut self, now: i64) {
        self.ended_at = Some(now);
    }

    fn drop_it(&mut self, now: i64) {
        if !self.is_dropped {
            self.is_dropped = true;
            self.end(now);
        }
    }

    /// Whether it still has to be found out what becomes of it. An own MR is of interest also when
    /// it was dropped: the lists of the host can be behind, or another login was used for a while.
    /// After the latter, it is not known any more to whom an MR was assigned.
    fn is_pending(&self, user: &str) -> bool {
        let author = self.info.author.as_ref();
        let is_own = self.info.roles.assignee
            || author.is_some_and(|author| author.username.eq_ignore_ascii_case(user));
        self.is_open() || (!self.is_finished() && is_own)
    }

    fn is_finished(&self) -> bool {
        MrStatus::of(&self.info).is_none()
    }
}

/// An MR with what follows from it and from the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequestEntry {
    pub merge_request: StoredMergeRequest,
    /// `None` when it is merged or closed.
    pub status: Option<MrStatus>,
    /// Where its branch is checked out.
    pub checkouts: Vec<Checkout>,
}

/// What is known about asking one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRecord {
    pub host: RemoteHost,
    /// The login that the stored MRs are for.
    pub user: Option<String>,
    pub last_success_at: Option<i64>,
    /// Why the last answer was not complete, so that MRs can be missing.
    pub incomplete: Option<String>,
    /// Why the last attempt failed. `None` when it did not. Safe to show.
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    pub last_error_kind: Option<RemoteErrorKind>,
    pub next_attempt_at: Option<i64>,
    /// Whether `user` has ever got a complete answer.
    pub(super) was_complete: bool,
}

impl HostRecord {
    pub(super) fn new(host: &RemoteHost) -> Self {
        Self {
            host: host.clone(),
            user: None,
            last_success_at: None,
            incomplete: None,
            last_error: None,
            last_error_at: None,
            last_error_kind: None,
            next_attempt_at: None,
            was_complete: false,
        }
    }

    /// Nothing about earlier attempts is left.
    fn of_answer(host: &RemoteHost, answer: &OpenMergeRequests, asked_at: i64) -> Self {
        Self {
            user: Some(answer.user.clone()),
            last_success_at: Some(asked_at),
            incomplete: answer.incomplete.clone(),
            was_complete: answer.is_complete(),
            ..Self::new(host)
        }
    }
}

/// What a user may want to be told. Each holds only in the refresh in which it becomes true.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct News {
    /// It has all approvals that it needs, and somebody else than the user has given one of those
    /// that are new.
    pub approved: bool,
    /// For this commit.
    pub pipeline_failed: bool,
    pub review_requested: bool,
}

impl News {
    /// For a login without a complete answer so far: what could not be read `before` can have been
    /// so all the time. When the gaps close with this answer (`had_gaps`), that holds for the role
    /// of a reviewer as well.
    fn leave_out_unread(&mut self, before: &StoredMergeRequest, had_gaps: bool) {
        self.approved &= before.last_known.is_approved.is_some();
        self.pipeline_failed &= before.last_known.has_failed.is_some();
        let was_no_reviewer = !had_gaps && !before.info.roles.reviewer;
        self.review_requested &= was_no_reviewer || before.info.own_review.is_some();
    }
}

/// A stored fact that is shown, or that the status depends on, has changed. The times of the host
/// and `fetched_at` are no such facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequestChange {
    /// As it is now.
    pub merge_request: MergeRequestInfo,
    /// `None` when it was not listed: it is new, or it has come back.
    pub before: Option<MrStatus>,
    /// `None` when it is not listed any more. The state tells whether it was merged or closed.
    pub after: Option<MrStatus>,
    /// Whoever wrote it. The user is told about an own MR or a review only, and never about one
    /// from a dependency bot; that is up to the caller.
    pub news: News,
}

/// What asking a host has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRefresh {
    pub changes: Vec<MergeRequestChange>,
    /// The first answer for this login. Everything in it is new, but it has not just happened.
    pub is_baseline: bool,
    /// Why MRs can be missing.
    pub incomplete: Option<String>,
    /// Why the host was not asked for the final state of all MRs that are missing in its answer.
    pub interruption: Option<RemoteError>,
}

/// An open MR that an answer did not have.
struct Missing {
    key: MergeRequestKey,
    /// Of its row. Another one means that a later answer had it.
    fetched_at: i64,
    /// Whether it follows from the answer that the MR is not in the lists of the user any more.
    is_certain: bool,
    /// Whether it was looked up since the host had it last, whatever came of that.
    is_repeated: bool,
}

struct Applied {
    refresh: HostRefresh,
    missing: Vec<Missing>,
}

/// Ask `host` for the MRs of the user and store the answer.
///
/// Fails when the host gives no answer. All MRs stay as they are then, and the reason is stored.
/// Ends early when it is not `wanted` any more. Do not run two for the same host at once: the older
/// answer could win.
pub(crate) fn refresh(
    db: &DbPool,
    api: &dyn RemoteApi,
    host: &RemoteHost,
    wanted: Wanted<'_>,
) -> Result<HostRefresh> {
    let asked_at = unix_now_secs();
    let answer = match api.open_merge_requests(host, wanted) {
        Ok(answer) => answer,
        Err(_) if !wanted() => return Err(WorkpotError::Cancelled),
        Err(e) => {
            db.with_write(|conn| record_failure(conn, host, &e, unix_now_secs()))?;
            return Err(e.into());
        }
    };
    let applied = db.with_write(|conn| apply_answer(conn, host, &answer, asked_at))?;
    let mut refresh = applied.refresh;
    for missing in applied.missing {
        match look_up(db, api, host, &missing, wanted) {
            Ok(change) => refresh.changes.extend(change),
            // What is stored by now has to be told, and the next refresh goes on from here.
            Err(e) => {
                let level = match e {
                    // The host is away or limits requests, which can last for hours.
                    WorkpotError::Remote(_) | WorkpotError::Cancelled => log::Level::Debug,
                    _ => log::Level::Warn,
                };
                log::log!(
                    level,
                    "the final state of merge requests is not known yet: {e}"
                );
                if let WorkpotError::Remote(e) = e {
                    refresh.interruption = Some(e);
                }
                break;
            }
        }
    }
    Ok(refresh)
}

/// Fails when it is of no use to ask for others.
fn look_up(
    db: &DbPool,
    api: &dyn RemoteApi,
    host: &RemoteHost,
    missing: &Missing,
    wanted: Wanted<'_>,
) -> Result<Option<MergeRequestChange>> {
    let MergeRequestKey {
        project, number, ..
    } = &missing.key;
    if !wanted() {
        return Err(WorkpotError::Cancelled);
    }
    // Can go on for as long as the MR exists, with every poll.
    let level = if missing.is_repeated {
        log::Level::Debug
    } else {
        log::Level::Warn
    };
    let outcome = match api.merge_request_outcome(host, project, *number, wanted) {
        Ok(outcome) => Some(outcome),
        Err(RemoteError::NotFound(_)) => None,
        Err(_) if !wanted() => return Err(WorkpotError::Cancelled),
        Err(RemoteError::Failed(reason)) => {
            log::log!(level, "cannot look up a merge request: {reason}");
            db.with_write(|conn| postpone(conn, missing, unix_now_secs()))?;
            return Ok(None);
        }
        Err(e) => {
            // The host answers other requests, or this one would not have been made. It must not
            // hold up the others for good.
            if e.kind() != RemoteErrorKind::RateLimited {
                log::log!(level, "cannot look up a merge request: {e}");
                db.with_write(|conn| postpone(conn, missing, unix_now_secs()))?;
            }
            return Err(e.into());
        }
    };
    db.with_write(|conn| apply_outcome(conn, missing, outcome.as_ref(), unix_now_secs()))
}

fn apply_answer(
    conn: &Connection,
    host: &RemoteHost,
    answer: &OpenMergeRequests,
    asked_at: i64,
) -> Result<Applied> {
    let tx = conn.unchecked_transaction()?;
    let last = mr_store::find_host(&tx, host)?;
    let is_same_user = last
        .user
        .as_ref()
        .is_some_and(|user| user.eq_ignore_ascii_case(&answer.user));
    let mut stored: BTreeMap<MergeRequestKey, StoredMergeRequest> =
        mr_store::list(&tx, Some(&mr_store::host_name(host)))?
            .into_iter()
            .map(|known| (known.info.key(), known))
            .collect();

    let was_complete = is_same_user && last.was_complete;
    // What shows up once the gaps are gone can have been there all the time.
    let had_gaps = !was_complete && answer.is_complete();

    let mut changes = Vec::new();
    if !is_same_user {
        changes = forget_user(&tx, &mut stored, answer, asked_at)?;
    }
    for info in &answer.merge_requests {
        if i64::try_from(info.number).is_err() {
            log::warn!("leaving out a merge request with an impossible number");
            continue;
        }
        let before = stored.remove(&info.key());
        let after = listed(info, before.as_ref(), answer.is_complete(), asked_at);
        mr_store::save(&tx, &after)?;
        let mut change = change(before.as_ref(), &after);
        if let Some(change) = &mut change {
            let before_info = before.as_ref().map(|before| &before.info);
            change.news.approved &= is_approved_by_others(before_info, info, &answer.user);
            match before.as_ref().filter(|before| !before.is_dropped) {
                None if had_gaps => change.news = News::default(),
                Some(before) if is_same_user && !was_complete => {
                    change.news.leave_out_unread(before, had_gaps)
                }
                _ => {}
            }
        }
        changes.extend(change);
    }
    let mut left: Vec<StoredMergeRequest> = stored.into_values().collect();
    left.retain(|merge_request| merge_request.is_pending(&answer.user));

    mr_store::purge_ended(&tx, asked_at - KEEP_FINISHED, asked_at - KEEP_DROPPED)?;
    let mut record = HostRecord::of_answer(host, answer, asked_at);
    record.was_complete |= was_complete;
    mr_store::save_host(&tx, &record)?;
    tx.commit()?;
    Ok(Applied {
        refresh: HostRefresh {
            changes,
            is_baseline: !is_same_user,
            incomplete: answer.incomplete.clone(),
            interruption: None,
        },
        missing: to_look_up(left, answer.is_complete(), asked_at),
    })
}

/// Another login: what the MRs were to the user before says nothing about the one of `answer`. The
/// open ones that are not in it have nothing to do with them.
fn forget_user(
    conn: &Connection,
    stored: &mut BTreeMap<MergeRequestKey, StoredMergeRequest>,
    answer: &OpenMergeRequests,
    now: i64,
) -> Result<Vec<MergeRequestChange>> {
    let listed: BTreeSet<MergeRequestKey> = answer
        .merge_requests
        .iter()
        .map(|info| info.key())
        .collect();
    let mut changes = Vec::new();
    for (key, merge_request) in stored {
        let before = merge_request.clone();
        merge_request.info.roles = Roles::default();
        merge_request.info.own_review = None;
        merge_request.last_known.is_review_missing = false;
        if listed.contains(key) {
            continue;
        }
        if before.is_open() {
            merge_request.drop_it(now);
            changes.extend(change(Some(&before), merge_request));
        }
        mr_store::save(conn, merge_request)?;
    }
    Ok(changes)
}

/// Those that wait longest come first, so that everyone has its turn.
fn to_look_up(mut left: Vec<StoredMergeRequest>, is_certain: bool, now: i64) -> Vec<Missing> {
    let was_just_asked = |merge_request: &StoredMergeRequest| {
        merge_request
            .asked_at
            .is_some_and(|at| (now - LOOKUP_PAUSE..=now).contains(&at))
    };
    left.retain(|merge_request| {
        (is_certain && !merge_request.is_dropped) || !was_just_asked(merge_request)
    });
    left.sort_by_key(|merge_request| merge_request.asked_at);
    left.truncate(MAX_LOOKUPS);
    left.into_iter()
        .map(|merge_request| Missing {
            key: merge_request.info.key(),
            fetched_at: merge_request.fetched_at,
            is_certain,
            is_repeated: merge_request.asked_at.is_some(),
        })
        .collect()
}

/// `outcome` is `None` when the host does not find the MR.
fn apply_outcome(
    conn: &Connection,
    missing: &Missing,
    outcome: Option<&MergeRequestOutcome>,
    now: i64,
) -> Result<Option<MergeRequestChange>> {
    change_missing(conn, missing, |merge_request| {
        merge_request.asked_at = Some(now);
        let Some(outcome) = outcome else {
            if missing.is_certain {
                merge_request.drop_it(now);
            }
            return;
        };
        let info = &mut merge_request.info;
        let was_merging = info.state == MergeRequestState::Merging;
        info.state = outcome.state.clone();
        info.updated_at = outcome.updated_at.or(info.updated_at);
        match outcome.state {
            MergeRequestState::Merged | MergeRequestState::Closed => {
                info.merged_at = outcome.merged_at;
                merge_request.closed_at = outcome.closed_at;
                if merge_request.is_dropped {
                    merge_request.is_dropped = false;
                    // Only own ones are looked up then, and the role can have been forgotten.
                    let roles = &mut merge_request.info.roles;
                    roles.author |= !roles.assignee;
                }
                merge_request.end(now);
            }
            // When merging has failed, the next answer has it again.
            MergeRequestState::Open if missing.is_certain && !was_merging => {
                merge_request.drop_it(now);
            }
            MergeRequestState::Open | MergeRequestState::Merging | MergeRequestState::Other(_) => {}
        }
    })
}

/// Let the others go first next time.
fn postpone(conn: &Connection, missing: &Missing, now: i64) -> Result<()> {
    change_missing(conn, missing, |merge_request| {
        merge_request.asked_at = Some(now);
    })
    .map(|_| ())
}

/// Nothing happens when the row has changed since it was found missing.
fn change_missing(
    conn: &Connection,
    missing: &Missing,
    edit: impl FnOnce(&mut StoredMergeRequest),
) -> Result<Option<MergeRequestChange>> {
    let tx = conn.unchecked_transaction()?;
    let Some(before) = mr_store::find(&tx, &missing.key)?
        .filter(|row| !row.is_finished() && row.fetched_at == missing.fetched_at)
    else {
        return Ok(None);
    };
    let mut after = before.clone();
    edit(&mut after);
    mr_store::save(&tx, &after)?;
    tx.commit()?;
    Ok(change(Some(&before), &after))
}

fn record_failure(
    conn: &Connection,
    host: &RemoteHost,
    error: &RemoteError,
    now: i64,
) -> Result<()> {
    let mut record = mr_store::find_host(conn, host)?;
    record.last_error = Some(error.to_string());
    record.last_error_at = Some(now);
    record.last_error_kind = Some(error.kind());
    mr_store::save_host(conn, &record)
}

pub(crate) fn plan_next_attempt(conn: &Connection, host: &RemoteHost, at: i64) -> Result<()> {
    let mut record = mr_store::find_host(conn, host)?;
    record.next_attempt_at = Some(at);
    mr_store::save_host(conn, &record)
}

pub(crate) fn hosts(conn: &Connection) -> Result<Vec<HostRecord>> {
    mr_store::list_hosts(conn)
}

/// All that concern the user, the merged and closed ones included.
pub(crate) fn entries(conn: &Connection) -> Result<Vec<MergeRequestEntry>> {
    // One transaction, so that the MRs and the catalog are from the same moment.
    let tx = conn.unchecked_transaction()?;
    let mut merge_requests = mr_store::list(&tx, None)?;
    merge_requests.retain(|merge_request| !merge_request.is_dropped);
    let infos: Vec<&MergeRequestInfo> = merge_requests.iter().map(|known| &known.info).collect();
    let checkouts = mr_matching::checkouts(&tx, &infos)?;
    Ok(merge_requests
        .into_iter()
        .zip(checkouts)
        .map(|(merge_request, checkouts)| MergeRequestEntry {
            status: merge_request.status(),
            merge_request,
            checkouts,
        })
        .collect())
}

/// The row for an MR that is in an answer.
fn listed(
    info: &MergeRequestInfo,
    before: Option<&StoredMergeRequest>,
    is_complete: bool,
    asked_at: i64,
) -> StoredMergeRequest {
    let mut info = info.clone();
    info.host.host = mr_store::host_name(&info.host);
    if let Some(people) = &mut info.approval.approved_by {
        // The order of the host says nothing.
        people.sort();
    }
    if let Some(before) = before {
        if !is_complete {
            keep_unread_facts(&mut info, &before.info);
        }
        keep_known_facts(&mut info, &before.info);
    }
    let mut last_known = before.map_or_else(LastKnown::default, |known| known.last_known.clone());
    last_known.update(&info, is_complete);
    StoredMergeRequest {
        info,
        last_known,
        closed_at: None,
        fetched_at: asked_at,
        is_dropped: false,
        ended_at: None,
        asked_at: None,
    }
}

/// Fill in what is missing because of an error of the host.
fn keep_unread_facts(new: &mut MergeRequestInfo, old: &MergeRequestInfo) {
    if new.own_review.is_none() && new.roles.reviewer {
        new.own_review.clone_from(&old.own_review);
    }
    if !is_same_commit(new, old) {
        return;
    }
    new.draft = new.draft.or(old.draft);
    new.changes_requested = new.changes_requested.or(old.changes_requested);
    if new.pipeline.is_none() {
        new.pipeline.clone_from(&old.pipeline);
    }
    if new.merge_status.is_none() && old.merge_status.is_some() {
        // The old one is looked at below.
        new.merge_status = Some(MergeStatus::Checking);
    }
    keep_approval(&mut new.approval, &old.approval);
}

/// `false` when it is not known.
fn is_same_commit(new: &MergeRequestInfo, old: &MergeRequestInfo) -> bool {
    new.head_commit.is_some() && new.head_commit == old.head_commit
}

/// Keep the verdict of the host while it is checking again, as long as the MR has the same head
/// commit.
///
/// Hosts check conflicts only now and then, for example after a push to the target branch. Until
/// then they say that they do not know, and the status would go back and forth. So what they said
/// last counts until they have checked again, also when the target branch has moved on since. All
/// other facts are always from the last answer.
fn keep_known_facts(new: &mut MergeRequestInfo, old: &MergeRequestInfo) {
    if new.author.is_none() {
        new.author.clone_from(&old.author);
    }
    if is_same_commit(new, old) {
        keep_merge_status(new, old);
    }
}

/// The numbers have a meaning only together with the verdict.
fn keep_approval(new: &mut Approval, old: &Approval) {
    if new.approved.is_none() && new.approved_by.is_none() {
        new.clone_from(old);
    } else if new.approved_by.is_none() && new.approved == old.approved {
        new.approved_by.clone_from(&old.approved_by);
    }
}

fn keep_merge_status(new: &mut MergeRequestInfo, old: &MergeRequestInfo) {
    if new.merge_status != Some(MergeStatus::Mergeable) {
        new.conflicts = new.conflicts.or(old.conflicts);
    }
    if new.merge_status != Some(MergeStatus::Checking) {
        return;
    }
    let has_new_discussion =
        new.open_discussions == Some(true) && old.open_discussions != Some(true);
    new.open_discussions = new.open_discussions.or(old.open_discussions);
    let is_over = match old.merge_status {
        None | Some(MergeStatus::NotOpen) => true,
        // It can block the merge.
        Some(MergeStatus::Mergeable) => has_new_discussion,
        Some(MergeStatus::Draft) => new.draft == Some(false),
        Some(MergeStatus::Conflicts) => new.conflicts == Some(false),
        _ => false,
    };
    if !is_over {
        new.merge_status.clone_from(&old.merge_status);
    }
}

fn change(
    before: Option<&StoredMergeRequest>,
    after: &StoredMergeRequest,
) -> Option<MergeRequestChange> {
    let was_listed = before.filter(|before| before.is_open());
    let is_same = was_listed.is_some_and(|before| {
        before.status() == after.status() && has_same_facts(&before.info, &after.info)
    });
    let was_and_is_dropped = after.is_dropped && before.is_some_and(|before| before.is_dropped);
    if is_same || was_and_is_dropped {
        return None;
    }
    Some(MergeRequestChange {
        merge_request: after.info.clone(),
        before: was_listed.and_then(StoredMergeRequest::status),
        after: after.status(),
        news: news(before, after),
    })
}

/// A comment changes the times, but nothing else that is known here. The page of the pipeline is not
/// stored, so it always differs.
fn has_same_facts(before: &MergeRequestInfo, after: &MergeRequestInfo) -> bool {
    let comparable = MergeRequestInfo {
        updated_at: before.updated_at,
        merged_at: before.merged_at,
        pipeline_url: before.pipeline_url.clone(),
        ..after.clone()
    };
    *before == comparable
}

fn news(before: Option<&StoredMergeRequest>, after: &StoredMergeRequest) -> News {
    if !after.is_open() {
        return News::default();
    }
    let unknown = LastKnown::default();
    let before = before.map_or(&unknown, |before| &before.last_known);
    let (info, now) = (&after.info, &after.last_known);
    let may_be_same_commit = before.failed_commit.is_none()
        || now.failed_commit.is_none()
        || before.failed_commit == now.failed_commit;
    News {
        approved: now.is_approved == Some(true) && before.is_approved != Some(true),
        pipeline_failed: now.has_failed == Some(true)
            && !(before.has_failed == Some(true) && may_be_same_commit),
        review_requested: info.own_review == Some(ReviewState::Unreviewed)
            && !before.is_review_missing,
    }
}

/// Whether somebody else than `user` is among those who have approved since `before`. Without a new
/// approval, for example when fewer are required now, everybody who has approved counts.
fn is_approved_by_others(
    before: Option<&MergeRequestInfo>,
    now: &MergeRequestInfo,
    user: &str,
) -> bool {
    let people = |info: &MergeRequestInfo| info.approval.approved_by.clone().unwrap_or_default();
    let known = before.map(people).unwrap_or_default();
    let approvers = people(now);
    let is_other = |who: &String| !who.eq_ignore_ascii_case(user);
    let mut new = approvers
        .iter()
        .filter(|who| !known.contains(who))
        .peekable();
    if new.peek().is_some() {
        new.any(is_other)
    } else {
        approvers.iter().any(is_other)
    }
}

/// Whether it has all approvals that it needs and somebody gave one. `None` when it is not known.
fn is_approved(info: &MergeRequestInfo) -> Option<bool> {
    match info.approval.approved {
        Some(true) => info.approval.is_given(),
        other => other,
    }
}
