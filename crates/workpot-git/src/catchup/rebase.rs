//! The plan of `--rebase`: which commits are replayed onto what, which are left out and why, and
//! whether the push may replace what the upstream has. When it cannot be shown that the commits
//! to replay are the branch's own, or that each one that is left out may be left out, the branch
//! is skipped.

use super::Request;
use super::checks;
use super::own;
use super::plan::{Candidate, Note, Planner, Push, Skip, Source, local};
use super::replay::Replay;
use super::update::FromUpstream;
use crate::base::Base;
use crate::branches::{Branches, Upstream};
use crate::landed::Checker;
use crate::refs::{HEADS, written_name};
use crate::restore::word;
use crate::{Oid, Result};
use std::collections::HashSet;
use std::ffi::OsStr;

/// A commit as it is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub commit: Oid,
    pub subject: String,
}

/// Why a commit of the branch is not in the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It belongs to a parent that has landed.
    Finished,
    /// It belongs to a parent that an amend or a rebase has rewritten.
    Rewritten,
    /// The new base has exactly the same change.
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub commit: Oid,
    pub subject: String,
    pub why: Why,
}

impl Planner<'_> {
    pub(super) fn listed(&self, commits: &[Oid]) -> Result<Vec<Listed>> {
        commits
            .iter()
            .map(|&commit| {
                let found = self.repo.history().find_commit(commit)?;
                let subject = found.summary_bytes().unwrap_or_default();
                Ok(Listed {
                    commit,
                    subject: String::from_utf8_lossy(subject).into_owned(),
                })
            })
            .collect()
    }

    fn merges_among(&self, commits: &[Oid]) -> Result<Vec<Oid>> {
        let mut merges = Vec::new();
        for &commit in commits {
            if self.repo.history().find_commit(commit)?.parent_count() > 1 {
                merges.push(commit);
            }
        }
        Ok(merges)
    }

    /// The unlanded merge commits of the branch and of its own upstream.
    pub(super) fn unlanded_merges(&self, branches: &Branches, name: &str) -> Result<Vec<Oid>> {
        let Some(branch) = local(branches, name) else {
            return Ok(Vec::new());
        };
        let mut commits = branches.unlanded(self.repo, self.plan.start)?;
        if let Some(tip) = branches.own_upstream(branch).and_then(|u| u.tip) {
            commits.extend(branches.unlanded(self.repo, tip)?);
        }
        let mut merges = self.merges_among(&commits)?;
        merges.sort_unstable();
        merges.dedup();
        Ok(merges)
    }

    /// What `--rebase` asks of the branch before anything else is looked at.
    pub(super) fn may_rebase(
        &mut self,
        branches: &Branches,
        name: &str,
        bases: &[Base],
    ) -> Result<Option<Skip>> {
        if !checks::keeps_reflogs(self.repo)? {
            return Ok(Some(Skip::NoReflog));
        }
        if let Some(folder) = checks::elsewhere(self.repo, name)? {
            return Ok(Some(Skip::Elsewhere(folder)));
        }
        if bases.len() > 1 {
            let names = bases.iter().map(|base| base.name.clone()).collect();
            return Ok(Some(Skip::SeveralBases(names)));
        }
        let merges = self.unlanded_merges(branches, name)?;
        if !merges.is_empty() {
            return Ok(Some(Skip::Merges(self.listed(&merges)?)));
        }
        // What has to be in the result, or be left out for a reason.
        self.plan.kept = branches.unlanded(self.repo, self.plan.start)?;
        Ok(None)
    }

    /// Both the branch and its upstream have moved on: replay what only the branch has onto the
    /// upstream.
    pub(super) fn rebase_on_upstream(
        &mut self,
        branches: &Branches,
        upstream: &Upstream,
        tip: Oid,
    ) -> Result<Option<Skip>> {
        let local_only = own::walk(self.repo, self.plan.start, &[tip])?;
        // Commits that a target has are not the branch's to copy.
        let unlanded: HashSet<Oid> = branches
            .unlanded(self.repo, self.plan.start)?
            .into_iter()
            .collect();
        let linear = local_only.iter().all(|commit| unlanded.contains(commit));
        let Some(&oldest) = local_only.first().filter(|_| linear) else {
            return Ok(Some(Skip::Rewritten {
                upstream: upstream.short_name(),
            }));
        };
        let fork = self.repo.history().find_commit(oldest)?.parent_id(0)?;
        let skip = self.add_rebase(
            Candidate {
                source: Source::Upstream,
                name: upstream.short_name(),
                refname: upstream.tracking.clone(),
                commit: tip,
                fast_forward: false,
                finished: Vec::new(),
            },
            Replay {
                fork,
                commits: local_only,
            },
        )?;
        Ok(skip)
    }

    /// The branch as the update leaves it: a commit of the repository that it has, and the ones
    /// that are replayed on top of that.
    fn line(&self) -> (Oid, Vec<Oid>) {
        match self.plan.steps.last() {
            Some(step) => (
                step.commit,
                step.rebase
                    .as_ref()
                    .map(|replay| replay.commits.clone())
                    .unwrap_or_default(),
            ),
            None => (self.plan.start, Vec::new()),
        }
    }

    /// Move the branch onto its only base: `git rebase --onto <base> <fork>`.
    pub(super) fn rebase_on_base(
        &mut self,
        branches: &Branches,
        name: &str,
        base: &Base,
    ) -> Result<Option<Skip>> {
        for behind in &base.behind {
            self.plan.notes.push(Note::Behind {
                name: base.name.clone(),
                lower: behind.name.clone(),
                commits: behind.commits,
            });
        }
        let onto = base.tip;
        let (tip, replayed) = self.line();
        if self.repo.contains(tip, onto)? {
            self.plan.notes.push(Note::Contained {
                name: base.name.clone(),
            });
            return Ok(None);
        }
        // What the base does not have, oldest first: all of it is replayed or left out.
        let mut line = own::walk(self.repo, tip, &[onto])?;
        for commit in &replayed {
            if !self.repo.contains(onto, *commit)? {
                line.push(*commit);
            }
        }
        let merges = self.merges_among(&line)?;
        if !merges.is_empty() {
            return Ok(Some(Skip::Merges(self.listed(&merges)?)));
        }
        let fork = self.fork(tip, &line, base)?;
        let (mut fork, mut replay) = self.after(tip, fork, &replayed, onto)?;
        let upstream = local(branches, name).and_then(|b| branches.own_upstream(b));
        let mut own = own::commits(self.repo, branches, name, upstream, &self.before)?;
        // What the update of this run brings from the own upstream is the branch's too.
        if let Some(update) = self.plan.steps.last() {
            own.extend(own::walk(self.repo, update.commit, &[self.plan.start])?);
        }
        let mut checker = Checker::new(self.repo, branches)?;
        let mut left_out = Vec::new();
        let mut lost = Vec::new();
        for &commit in line.iter().filter(|commit| !replay.contains(commit)) {
            let mut of_base = false;
            // What a branch of now holds, and the base lacks, is not the base's to stand for.
            for &parent in &base.parents {
                of_base |= self.repo.contains(parent, commit)?;
            }
            // An own commit is left out only when the base has its work.
            if of_base && (!own.contains(&commit) || self.landed(&mut checker, commit, onto)?) {
                let why = if base.finished.is_empty() {
                    Why::Rewritten
                } else {
                    Why::Finished
                };
                left_out.push((commit, why));
            } else {
                lost.push(commit);
            }
        }
        if !lost.is_empty() {
            return Ok(Some(Skip::WouldLose {
                commits: self.listed(&lost)?,
                command: rebase_by_hand(self.repo, &base.refname, fork, name),
            }));
        }
        // A parent that was deleted after it landed, as with an explicit base: the last commit
        // that the branch did not make itself and that the base has is where the branch begins.
        let mut landed = None;
        for (position, &commit) in replay.iter().enumerate() {
            if own.contains(&commit) {
                break;
            }
            if !self.is_empty(commit)? && self.landed(&mut checker, commit, onto)? {
                landed = Some(position);
            }
        }
        if let Some(position) = landed {
            fork = replay[position];
            left_out.extend(replay.drain(..=position).map(|c| (c, Why::Finished)));
        }
        let unsure: Vec<Oid> = replay
            .iter()
            .filter(|commit| !own.contains(commit))
            .copied()
            .collect();
        if !unsure.is_empty() {
            return Ok(Some(Skip::Uncertain {
                commits: self.listed(&unsure)?,
                command: rebase_by_hand(self.repo, &base.refname, fork, name),
            }));
        }
        for (commit, why) in left_out {
            let subject = self.listed(&[commit])?.remove(0).subject;
            self.plan.left_out.push(LeftOut {
                commit,
                subject,
                why,
            });
        }
        let next = Candidate {
            source: Source::Base,
            name: base.name.clone(),
            refname: base.refname.clone(),
            commit: onto,
            fast_forward: false,
            finished: base.finished.clone(),
        };
        // Nothing of the branch is replayed or left behind: that is a fast-forward.
        if replay.is_empty() && self.plan.left_out.is_empty() && self.repo.contains(onto, tip)? {
            self.add(Candidate {
                fast_forward: true,
                ..next
            })
        } else {
            self.add_rebase(
                next,
                Replay {
                    fork,
                    commits: replay,
                },
            )
        }
    }

    /// The fork commit: the recorded one, or, when the update moved the branch to `tip`, the one
    /// of the recorded base and that, whichever leaves the fewest commits to replay.
    fn fork(&self, tip: Oid, line: &[Oid], base: &Base) -> Result<Oid> {
        if tip == self.plan.start {
            return Ok(base.fork);
        }
        let history = self.repo.history();
        let mut found = vec![base.fork];
        for &other in &base.tips {
            match history.merge_bases(other, tip) {
                Ok(bases) => found.extend(bases.iter().copied()),
                Err(e) if e.code() == git2::ErrorCode::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut best: Option<(usize, Oid)> = None;
        for commit in found {
            if !self.repo.contains(tip, commit)? {
                continue;
            }
            let mut left = 0;
            for &of_line in line {
                left += usize::from(!self.repo.contains(commit, of_line)?);
            }
            if best.is_none_or(|(fewest, _)| left < fewest) {
                best = Some((left, commit));
            }
        }
        // Without one in the history of the new tip, the base itself: everything is replayed.
        match best {
            Some((_, commit)) => Ok(commit),
            None => Ok(history.merge_base(tip, base.tip)?),
        }
    }

    /// What git replays after `fork`: the commits of the line that follow it. The fork moves on
    /// past commits that the base has, which git would replay all the same.
    fn after(
        &self,
        tip: Oid,
        mut fork: Oid,
        replayed: &[Oid],
        onto: Oid,
    ) -> Result<(Oid, Vec<Oid>)> {
        let mut commits = own::walk(self.repo, tip, &[fork])?;
        commits.extend_from_slice(replayed);
        let mut had = 0;
        for &commit in &commits {
            if !self.repo.contains(onto, commit)? {
                break;
            }
            had += 1;
        }
        if had > 0 {
            fork = commits[had - 1];
            commits.drain(..had);
        }
        Ok((fork, commits))
    }

    /// Whether the work of `commit`, and of all below it, landed, and `onto` has that.
    fn landed(&self, checker: &mut Checker<'_>, commit: Oid, onto: Oid) -> Result<bool> {
        let Some(proof) = checker.check(commit)? else {
            return Ok(false);
        };
        self.repo
            .contains(onto, proof.commit.unwrap_or(proof.target.tip))
    }

    fn is_empty(&self, commit: Oid) -> Result<bool> {
        let commit = self.repo.history().find_commit(commit)?;
        Ok(commit.parent(0)?.tree_id() == commit.tree_id())
    }

    /// What happens with a push after the rebase, or the reason to change nothing at all.
    pub(super) fn push_rewritten(
        &mut self,
        branches: &Branches,
        name: &str,
        request: &Request<'_>,
        lease: bool,
    ) -> Result<std::result::Result<Push, Skip>> {
        let plain = self.push(branches, name, request)?;
        let Some(upstream) = local(branches, name).and_then(|b| branches.own_upstream(b)) else {
            return Ok(Ok(plain));
        };
        let Some(tip) = upstream.tip else {
            return Ok(Ok(plain));
        };
        // These stand in the way of any push.
        if matches!(
            plain,
            Push::NotFetched | Push::FetchFailed { .. } | Push::NoReflog | Push::UpToDate { .. }
        ) {
            return Ok(Ok(plain));
        }
        let remote = upstream.remote.clone();
        let rebased_before = own::log(self.repo, name)?
            .iter()
            .any(|entry| entry.rebase_moved());
        let from = FromUpstream {
            repo: self.repo,
            branches,
            branch: name,
            tip: self.plan.start,
            upstream,
            before: &self.before,
        };
        // A rebase makes copies, so what was taken off the upstream is looked for in every tip
        // that the branch has had.
        let taken_off = || -> Result<Option<Push>> {
            let mut tips = vec![self.plan.start];
            for entry in own::log(self.repo, name)? {
                tips.extend([entry.old, entry.new]);
            }
            tips.sort_unstable();
            tips.dedup();
            for one in tips {
                if one.is_zero() || self.repo.history().find_commit(one).is_err() {
                    continue;
                }
                let had = FromUpstream { tip: one, ..from };
                if had.was_taken_off(tip)? {
                    return Ok(Some(Push::TakenOff {
                        remote: remote.clone(),
                    }));
                }
                if had.may_have_been_removed(tip)? {
                    return Ok(Some(Push::Unknowable {
                        remote: remote.clone(),
                        branch: name.to_string(),
                    }));
                }
            }
            Ok(None)
        };
        if self.has(tip)? {
            // Nothing of the upstream is replaced.
            let refused = if rebased_before && matches!(plain, Push::To { .. }) {
                taken_off()?
            } else {
                None
            };
            return Ok(Ok(refused.unwrap_or(plain)));
        }
        // This run replaces it when the branch has it now, or with its update.
        let line = self.line_before_base();
        let replaced_now = self.rebases_base() && self.repo.contains(line, tip)?;
        if !replaced_now && !own::rewritten_by_rebase(self.repo, name, tip)? {
            return Ok(Ok(if lease {
                Push::NotRewritten { remote }
            } else {
                Push::Diverged { remote }
            }));
        }
        if !lease {
            return Ok(Err(Skip::NeedsLease {
                upstream: upstream.short_name(),
            }));
        }
        Ok(Ok(taken_off()?.unwrap_or(Push::Lease { remote })))
    }

    fn rebases_base(&self) -> bool {
        self.plan
            .steps
            .iter()
            .any(|step| step.source == Source::Base && step.rebase.is_some())
    }

    /// The commit of the repository that holds what the branch has before the move to the base.
    fn line_before_base(&self) -> Oid {
        let update = self
            .plan
            .steps
            .iter()
            .find(|step| step.source == Source::Upstream);
        update.map_or(self.plan.start, |step| step.commit)
    }
}

/// The way out when the commits cannot be told apart: the command for the user to run once they
/// have looked. The reflog then shows what the branch is made of.
fn rebase_by_hand(repo: &crate::repo::Repo, base: &str, fork: Oid, name: &str) -> String {
    let base = written_name(repo.history(), base);
    let branch = written_name(repo.history(), &format!("{HEADS}{name}")).to_string();
    format!(
        "git rebase --onto {} {fork} {}",
        word(OsStr::new(base)),
        word(OsStr::new(&branch))
    )
}
