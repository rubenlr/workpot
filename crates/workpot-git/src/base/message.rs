//! Rule 4: what a merge commit and a reflog call the branches that were merged.

use super::{Finder, Subject};
use crate::refs::{HEADS, REMOTES};

/// The branches in the first line of a merge message, as git and the hosts write them.
pub(super) fn named_in_subject(subject: &str) -> Vec<String> {
    let mut words = subject.split_whitespace();
    if words.next() != Some("Merge") {
        return Vec::new();
    }
    let words: Vec<&str> = words.collect();
    // `Merge pull request #1 from owner/branch`, or `... from branch to target`.
    if words.starts_with(&["pull", "request"]) {
        let Some(at) = words.iter().position(|word| *word == "from") else {
            return Vec::new();
        };
        let Some(from) = words.get(at + 1) else {
            return Vec::new();
        };
        let name = if words.get(at + 2) == Some(&"to") {
            Some(*from)
        } else {
            from.split_once('/').map(|(_, branch)| branch)
        };
        return name.map(str::to_string).into_iter().collect();
    }
    // `Merge branch 'a', tag 'v1' and remote-tracking branch 'origin/b' into c`.
    let mut names = Vec::new();
    let mut of_a_branch = false;
    for word in words
        .into_iter()
        .take_while(|w| !matches!(*w, "into" | "of"))
    {
        match word {
            "branch" | "branches" => of_a_branch = true,
            "tag" | "tags" | "commit" | "commits" => of_a_branch = false,
            _ => {
                let quoted = word
                    .trim_end_matches(',')
                    .strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''));
                if let Some(name) = quoted.filter(|_| of_a_branch) {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

/// The remote and the refs among the arguments of a `merge` or a `pull`: without the options,
/// and without the values of those that take the next word.
fn refs_of<'m>(words: impl Iterator<Item = &'m str>) -> Vec<&'m str> {
    let mut refs = Vec::new();
    let mut value = false;
    for word in words {
        if value {
            value = false;
        } else if word.starts_with('-') {
            value = matches!(word, "-s" | "--strategy" | "-X" | "--strategy-option");
        } else {
            refs.push(word);
        }
    }
    refs
}

impl Finder<'_> {
    /// What `merge a b: ...` and `pull origin a: ...` in the reflog of R name. A `pull` without
    /// arguments merges the upstream.
    pub(super) fn reflog_claims(&self, subject: &Subject, message: &str) -> Vec<String> {
        let Some((action, _)) = message.split_once(": ") else {
            return Vec::new();
        };
        let mut words = action.split_whitespace();
        let command = words.next();
        let arguments = refs_of(words);
        let named: Vec<String> = match command {
            Some("merge") => arguments.iter().map(ToString::to_string).collect(),
            Some("pull") if arguments.len() > 1 => {
                arguments[1..].iter().map(ToString::to_string).collect()
            }
            Some("pull") => subject
                .name
                .as_deref()
                .and_then(|name| self.local_branch(name))
                .and_then(|branch| branch.upstream.as_ref())
                .map(|upstream| upstream.name.clone())
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        self.claims(&named)
    }

    /// What is written for a branch, as branch names. A commit or a tag names none.
    pub(super) fn claims(&self, written: &[String]) -> Vec<String> {
        written
            .iter()
            .filter(|written| self.may_be_a_branch(written))
            .map(|written| self.branch_name(written))
            .collect()
    }

    /// Whether what is written can be the name of a branch, one that is gone too.
    pub(super) fn may_be_a_branch(&self, written: &str) -> bool {
        let is_ref = written.starts_with(HEADS) || written.starts_with(REMOTES);
        if is_ref || self.group(&self.branch_name(written)).is_some() {
            return true;
        }
        let history = self.repo.history();
        let expression = written.contains(['~', '^', ':']) || written.contains("@{");
        let tag = history
            .find_reference(&format!(
                "refs/tags/{}",
                written.trim_start_matches("refs/tags/")
            ))
            .is_ok();
        let commit = written.len() >= 4
            && written.bytes().all(|byte| byte.is_ascii_hexdigit())
            && history.revparse_single(written).is_ok();
        !(expression || tag || commit || matches!(written, "HEAD" | "FETCH_HEAD" | "ORIG_HEAD"))
    }

    /// The branch name in what a reflog or a message calls a branch: `feat`, `origin/feat` or a
    /// full ref. What is no branch stays as it is, without a remote, and matches none.
    pub(super) fn branch_name(&self, written: &str) -> String {
        let short = written.strip_prefix(HEADS).unwrap_or(written);
        if self.group(short).is_some() {
            return short.to_string();
        }
        let short = short.strip_prefix(REMOTES).unwrap_or(short);
        self.remote_names()
            .filter_map(|remote| short.strip_prefix(remote)?.strip_prefix('/'))
            .min_by_key(|name| name.len())
            .unwrap_or(short)
            .to_string()
    }

    fn remote_names(&self) -> impl Iterator<Item = &str> {
        self.remote_branches
            .iter()
            .map(|branch| branch.remote.as_str())
            .chain(self.defaults.iter().map(|(remote, _)| remote.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::named_in_subject;

    #[test]
    fn merge_messages_of_git_and_of_hosts_name_the_merged_branches() {
        for (subject, names) in [
            ("Merge branch 'a/b'", vec!["a/b"]),
            ("Merge branch 'a' into main", vec!["a"]),
            ("Merge branch 'a' into 'main'", vec!["a"]),
            (
                "Merge branch 'a' of git.example.com:acme/platform into a",
                vec!["a"],
            ),
            (
                "Merge remote-tracking branch 'origin/a' into b",
                vec!["origin/a"],
            ),
            ("Merge branches 'a', 'b' and 'c'", vec!["a", "b", "c"]),
            ("Merge branch 'a', tag 'v1' into b", vec!["a"]),
            ("Merge pull request #1 from someone/feat/a", vec!["feat/a"]),
            (
                "Merge pull request #1 in PRJ/repo from feat/a to main",
                vec!["feat/a"],
            ),
            ("Merge tag 'v1'", vec![]),
            ("Merge commit 'abc1234' into b", vec![]),
            ("merged the parser", vec![]),
        ] {
            assert_eq!(named_in_subject(subject), names, "{subject}");
        }
    }
}
