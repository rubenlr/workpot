//! What is deleted, what stays, and that a deleted branch can be restored.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture, isolate};
use std::process::Command;
use workpot_git::branches::Branches;
use workpot_git::delete::{Builder, Deleted, Deleter, Kept, Outcome};
use workpot_git::leftovers::{Leftover, Listing, list};
use workpot_git::repo::Repo;

struct Read {
    repo: Repo,
    branches: Branches,
    listing: Listing,
}

impl Read {
    fn of(fixture: &Fixture) -> Self {
        let repo = Repo::discover(&fixture.work).expect("repo");
        let branches = Branches::read(&repo, &[]).expect("branches");
        let listing = list(&repo, &branches);
        Self {
            repo,
            branches,
            listing,
        }
    }

    fn branch(&self, name: &str) -> &Leftover {
        self.listing
            .branches
            .iter()
            .find(|branch| branch.name == name)
            .expect(name)
    }

    fn delete(&self, name: &str) -> Outcome {
        Deleter::new(&self.repo, &self.branches, &self.listing)
            .delete(self.branch(name))
            .expect("delete")
    }

    fn deleted(&self, name: &str) -> Deleted {
        match self.delete(name) {
            Outcome::Deleted(deleted) => deleted,
            Outcome::Kept(why) => panic!("{name} is kept: {why}"),
        }
    }

    fn kept(&self, name: &str) -> Kept {
        match self.delete(name) {
            Outcome::Kept(why) => why,
            Outcome::Deleted(_) => panic!("{name} is deleted"),
        }
    }
}

fn exists(repo: &Fixture, name: &str) -> bool {
    !repo.git(&["branch", "--list", "--", name]).is_empty()
}

/// Paste the command into a shell, somewhere else than in the repository.
fn restore(repo: &Fixture, command: &str) {
    let mut shell = Command::new("sh");
    isolate(&mut shell, repo.dir.path());
    let status = shell
        .args(["-c", command])
        .current_dir(repo.dir.path())
        .status()
        .expect("sh");
    assert!(status.success(), "{command}");
}

/// The whole branch as one commit on `main`, as a host does it.
fn squash(repo: &Fixture, name: &str) {
    repo.git(&["merge", "-q", "--squash", name]);
    repo.git(&["commit", "-q", "-m", "squashed"]);
    repo.git(&["push", "-q", "origin", "main"]);
}

/// A squashed `parent` of two commits, so that no rebase proves it, and `child` on top of it.
fn squashed_parent_with_a_child() -> Fixture {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "parent"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "-c", "child"]);
    repo.commit("three");
    repo.git(&["switch", "-q", "main"]);
    squash(&repo, "parent");
    repo
}

fn built_on(kept: Kept) -> Vec<Builder> {
    match kept {
        Kept::BuiltOn { builders, .. } => builders,
        other => panic!("{other}"),
    }
}

#[test]
fn deleted_branch_is_restored_with_its_settings() {
    let repo = fixture();
    let name = "it's-$(a)";
    repo.branch_with_commit(name);
    repo.git(&["push", "-q", "-u", "origin", name]);
    repo.land(name);
    let tip = repo.git(&["rev-parse", name]);
    repo.git(&[
        "config",
        &format!("branch.{name}.description"),
        "first\nsecond",
    ]);

    let deleted = Read::of(&repo).deleted(name);

    assert!(!exists(&repo, name));
    assert_eq!(deleted.commit.to_string(), tip);
    assert_eq!(deleted.upstream, Some(format!("origin/{name}")));
    assert_eq!(deleted.note, None);
    restore(&repo, &deleted.restore);
    assert_eq!(repo.git(&["rev-parse", name]), tip);
    let upstream = format!("{name}@{{upstream}}");
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", &upstream]),
        format!("origin/{name}")
    );
    let description = format!("branch.{name}.description");
    assert_eq!(repo.git(&["config", &description]), "first\nsecond");
}

#[test]
fn names_that_start_with_a_dash_or_hide_characters_are_restored() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "main"]);
    let tip = repo.git(&["rev-parse", "feat"]);
    squash(&repo, "feat");
    repo.git(&["branch", "-q", "-D", "feat"]);
    let names = ["-x", "a\u{202e}b"];
    for name in names {
        repo.git(&["update-ref", &format!("refs/heads/{name}"), &tip]);
    }

    let read = Read::of(&repo);

    for name in names {
        let refname = format!("refs/heads/{name}");
        let deleted = read.deleted(name);
        assert_eq!(repo.git(&["for-each-ref", &refname]), "", "{name:?}");
        assert!(
            !deleted.restore.contains('\u{202e}'),
            "{:?}",
            deleted.restore
        );
        restore(&repo, &deleted.restore);
        assert_eq!(repo.git(&["rev-parse", &refname]), tip, "{name:?}");
    }
}

#[test]
fn branch_that_is_not_finished_is_never_deleted() {
    let repo = fixture();
    repo.branch_with_commit("local");
    repo.git(&["branch", "new"]);

    let read = Read::of(&repo);

    assert_eq!(read.kept("local"), Kept::NotFinished);
    assert_eq!(read.kept("new"), Kept::NotFinished);
    assert!(exists(&repo, "local") && exists(&repo, "new"));
}

#[test]
fn finished_parent_is_kept_until_the_child_has_caught_up() {
    let repo = squashed_parent_with_a_child();

    let kept = built_on(Read::of(&repo).kept("parent"));
    assert_eq!(kept, [Builder::Branch("child".to_string())]);
    assert!(exists(&repo, "parent"));

    repo.git(&["switch", "-q", "child"]);
    repo.git(&["merge", "-q", "-m", "catch up", "origin/main"]);
    repo.git(&["switch", "-q", "main"]);

    Read::of(&repo).deleted("parent");
}

/// Only a simulated merge proves this one, so there is no commit to look for in the child.
#[test]
fn parent_that_landed_in_other_commits_is_kept_until_the_child_has_them() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "parent"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "-c", "child"]);
    repo.commit("three");
    repo.git(&["switch", "-q", "main"]);
    // One commit with the work of both, and with more.
    std::fs::write(repo.work.join("one"), "one").expect("write");
    std::fs::write(repo.work.join("two"), "two").expect("write");
    std::fs::write(repo.work.join("more"), "more").expect("write");
    repo.git(&["add", "one", "two", "more"]);
    repo.git(&["commit", "-q", "-m", "all"]);
    repo.git(&["push", "-q", "origin", "main"]);
    let read = Read::of(&repo);
    assert_eq!(
        read.branch("parent").proof.as_ref().expect("proof").commit,
        None
    );
    assert_eq!(built_on(read.kept("parent")).len(), 1);

    repo.git(&["switch", "-q", "child"]);
    repo.git(&["merge", "-q", "-m", "catch up", "origin/main"]);
    repo.git(&["switch", "-q", "main"]);
    // `main` moving on does not matter.
    repo.commit("later");
    repo.git(&["push", "-q", "origin", "main"]);

    Read::of(&repo).deleted("parent");
}

#[test]
fn detached_head_on_the_commits_of_a_squashed_branch_keeps_it() {
    let repo = squashed_parent_with_a_child();
    repo.git(&["branch", "-q", "-D", "child"]);
    repo.git(&["switch", "-q", "--detach", "parent"]);

    let kept = built_on(Read::of(&repo).kept("parent"));

    assert!(matches!(kept[..], [Builder::DetachedHead(_)]), "{kept:?}");
}

#[test]
fn finished_branches_of_one_stack_do_not_keep_each_other() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "lower"]);
    repo.commit("one");
    repo.git(&["switch", "-q", "-c", "upper"]);
    repo.commit("two");
    repo.git(&["branch", "copy"]);
    repo.git(&["switch", "-q", "main"]);
    squash(&repo, "upper");

    let read = Read::of(&repo);

    for name in ["lower", "upper", "copy"] {
        read.deleted(name);
    }
}

#[test]
fn branch_in_a_worktree_is_kept_also_during_a_rebase() {
    let repo = fixture();
    for name in ["here", "there", "rebased"] {
        repo.branch_with_commit(name);
        repo.land(name);
    }
    let there = repo.dir.path().join("there");
    let rebased = repo.dir.path().join("rebased");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        there.to_str().expect("path"),
        "there",
    ]);
    repo.git(&[
        "worktree",
        "add",
        "-q",
        rebased.to_str().expect("path"),
        "rebased",
    ]);
    // Stops with the branch detached.
    let mut rebase = Command::new("git");
    isolate(&mut rebase, repo.dir.path());
    let status = rebase
        .arg("-C")
        .arg(&rebased)
        .args([
            "rebase",
            "-q",
            "--force-rebase",
            "--exec",
            "false",
            "HEAD~1",
        ])
        .status()
        .expect("git");
    assert!(!status.success());
    repo.git(&["switch", "-q", "here"]);

    let read = Read::of(&repo);

    for name in ["here", "there"] {
        let kept = read.kept(name);
        assert!(
            matches!(
                kept,
                Kept::CheckedOut {
                    prunable: false,
                    ..
                }
            ),
            "{kept}"
        );
    }
    let kept = read.kept("rebased");
    assert!(matches!(kept, Kept::Refused(_)), "{kept}");
    assert!(exists(&repo, "rebased"));
}

#[test]
fn branch_that_moved_after_it_was_listed_is_kept() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.land("feat");
    let read = Read::of(&repo);
    repo.git(&["switch", "-q", "feat"]);
    repo.commit("more");
    repo.git(&["switch", "-q", "main"]);

    let kept = read.kept("feat");

    assert!(matches!(kept, Kept::Moved { now: Some(_) }), "{kept}");
    assert!(exists(&repo, "feat"));
}
