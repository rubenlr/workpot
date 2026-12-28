//! How a doubt is settled: `branch.<name>.base` names the bases. It replaces the whole list, so
//! each choice sets every base that is sure, and then the chosen one.

use super::explicit::base_key;
use super::names::Speaks;
use super::{Ambiguity, Answer, Candidate, Doubt, Finder, Found, Graph, Subject, short_name};
use crate::Result;
use crate::refs::HEADS;
use crate::restore;
use std::path::PathBuf;

/// One way to settle a doubt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The local branch whose bases the command sets: R, or for [`Doubt::Order`] the branch
    /// below R that is in doubt.
    pub branch: String,
    /// The base that it adds to the sure ones.
    pub base: String,
    /// A POSIX shell command.
    pub command: String,
    /// The branch has an earlier doubt: the command adds its base to what the command of that
    /// one set, so it is run after it.
    pub adds: bool,
}

impl Finder<'_> {
    /// For each entry of [`Graph::ambiguous`] of `found`, in its order, the choices that there
    /// are. An entry is empty where no setting helps: R is not a local branch, or whether a
    /// branch is finished could not be checked.
    ///
    /// # Errors
    ///
    /// When the history of a branch below R cannot be read.
    pub fn settle(&mut self, found: &Found) -> Result<Vec<Vec<Choice>>> {
        let Answer::Bases(graph) = &found.answer else {
            return Ok(Vec::new());
        };
        let mut passed: Vec<String> = found.branch.iter().cloned().collect();
        graph
            .ambiguous
            .iter()
            .map(|ambiguity| match &ambiguity.doubt {
                Doubt::Order(branch) => self.settle_below(branch, &mut passed),
                _ => found.branch.as_deref().map_or(Ok(Vec::new()), |branch| {
                    self.own_choices(branch, graph, ambiguity)
                }),
            })
            .collect()
    }

    /// The choices that the bases of `branch` itself give for a doubt. There are none for a doubt
    /// about another branch, or about a check that failed.
    fn own_choices(
        &mut self,
        branch: &str,
        graph: &Graph,
        ambiguity: &Ambiguity,
    ) -> Result<Vec<Choice>> {
        match ambiguity.doubt {
            Doubt::Source | Doubt::Merge(_) | Doubt::Ref(_) => {
                // The list is replaced by one command only, that of the first doubt.
                let adds = graph
                    .ambiguous
                    .iter()
                    .take_while(|earlier| !std::ptr::eq(*earlier, ambiguity))
                    .any(settable);
                self.choices(branch, graph, &ambiguity.candidates, adds)
            }
            Doubt::Order(_) | Doubt::Finished(_) => Ok(Vec::new()),
        }
    }

    /// Whether another base is below `branch` is not clear, because a branch at or below it is
    /// in doubt: the choices are those of the highest such branch, going down.
    fn settle_below(&mut self, branch: &str, passed: &mut Vec<String>) -> Result<Vec<Choice>> {
        if self.local_branch(branch).is_none() || passed.iter().any(|name| name == branch) {
            return Ok(Vec::new());
        }
        passed.push(branch.to_string());
        let found = self.find(&format!("{HEADS}{branch}"), &[])?;
        let Answer::Bases(graph) = &found.answer else {
            passed.pop();
            return Ok(Vec::new());
        };
        let mut choices = Vec::new();
        for ambiguity in &graph.ambiguous {
            choices.extend(self.own_choices(branch, graph, ambiguity)?);
        }
        // Its own bases are clear, so the doubt is lower.
        if choices.is_empty() {
            let lower = graph.ambiguous.iter().filter_map(|a| match &a.doubt {
                Doubt::Order(name) => Some(name),
                _ => None,
            });
            for name in lower.chain(graph.bases.iter().map(|base| &base.name)) {
                choices.extend(self.settle_below(name, passed)?);
            }
        }
        passed.pop();
        Ok(choices)
    }

    /// A command for each of `candidates` that shares history with R.
    fn choices(
        &mut self,
        branch: &str,
        graph: &Graph,
        candidates: &[Candidate],
        adds: bool,
    ) -> Result<Vec<Choice>> {
        let subject = self.subject(&format!("{HEADS}{branch}"))?;
        let sure = self.sure_values(&subject, graph)?;
        let key = base_key(branch);
        // Not that of a linked worktree, which goes away with it. Without the `/` at its end.
        let git_dir: PathBuf = self.repo.history().commondir().components().collect();
        let mut choices = Vec::new();
        for candidate in candidates.iter().filter(|c| may_be_set(c)) {
            let base = self.value_of(&subject, &candidate.refname)?;
            let setting = |value: &String| (key.clone(), value.into());
            let command = if adds {
                restore::add_command(&git_dir, &setting(&base))
            } else {
                let mut values = sure.clone();
                if !values.contains(&base) {
                    values.push(base.clone());
                }
                let settings: Vec<restore::Setting> = values.iter().map(setting).collect();
                restore::config_command(&git_dir, &settings)
            };
            choices.push(Choice {
                branch: branch.to_string(),
                base,
                command,
                adds,
            });
        }
        Ok(choices)
    }

    /// What to write for the bases of `graph` that are sure, each once.
    fn sure_values(&mut self, subject: &Subject, graph: &Graph) -> Result<Vec<String>> {
        let mut sure = Vec::new();
        for base in &graph.bases {
            // A finished branch that was named stays named: it is replaced again, and the fork
            // commit stays where it is.
            let finished = base
                .finished
                .first()
                .filter(|name| self.group(name).is_some());
            let value = match finished {
                Some(name) => name.clone(),
                None => self.value_of(subject, &base.refname)?,
            };
            if !sure.contains(&value) {
                sure.push(value);
            }
        }
        Ok(sure)
    }

    /// What to write for the ref `refname`: its short name, when the config reads that as this
    /// ref, and `git config` does not take it for an option.
    fn value_of(&mut self, subject: &Subject, refname: &str) -> Result<String> {
        let short = short_name(refname);
        let found = self.named(subject, short)?;
        let same = matches!(&found, Speaks::One(one) if one.refname == refname);
        Ok(if same && !short.starts_with('-') {
            short.to_string()
        } else {
            refname.to_string()
        })
    }
}

/// Whether the candidate can be named as a base: it has a history in common.
fn may_be_set(candidate: &Candidate) -> bool {
    candidate.fork.is_some()
}

/// Whether the doubt has a command.
fn settable(ambiguity: &Ambiguity) -> bool {
    matches!(
        ambiguity.doubt,
        Doubt::Source | Doubt::Merge(_) | Doubt::Ref(_)
    ) && ambiguity.candidates.iter().any(may_be_set)
}
