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
    let mut shell = Command::new("/bin/sh");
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

fn add_worktree(repo: &Fixture, name: &str) -> std::path::PathBuf {
    let path = repo.dir.path().join(format!("tree-{name}"));
    repo.git(&["worktree", "add", "-q", path.to_str().expect("path"), name]);
    path
}

#[test]
fn locked_and_prunable_worktrees_keep_their_branch() {
    let repo = fixture();
    for name in ["locked", "lost"] {
        repo.branch_with_commit(name);
        repo.land(name);
    }
    let locked = add_worktree(&repo, "locked");
    repo.git(&["worktree", "lock", locked.to_str().expect("path")]);
    std::fs::remove_dir_all(add_worktree(&repo, "lost")).expect("remove");

    let read = Read::of(&repo);

    let kept = read.kept("locked");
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
    assert!(
        kept.to_string().contains("switch to another branch"),
        "{kept}"
    );
    let kept = read.kept("lost");
    assert!(
        matches!(kept, Kept::CheckedOut { prunable: true, .. }),
        "{kept}"
    );
    assert!(kept.to_string().contains("git worktree prune"), "{kept}");

    repo.git(&["worktree", "prune"]);
    Read::of(&repo).deleted("lost");
    assert!(exists(&repo, "locked"));
}

#[test]
fn branch_in_a_bisect_in_another_worktree_is_kept() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.commit("one");
    repo.commit("two");
    repo.commit("three");
    repo.git(&["switch", "-q", "main"]);
    repo.land("feat");
    let tree = add_worktree(&repo, "feat");
    repo.git_in(&tree, &["bisect", "start", "HEAD", "HEAD~3"]);
    assert_eq!(repo.git_in(&tree, &["branch", "--show-current"]), "");

    let kept = Read::of(&repo).kept("feat");

    assert!(matches!(kept, Kept::Refused(_)), "{kept}");
    assert!(exists(&repo, "feat"));
}

#[test]
fn branch_that_head_of_a_bare_repository_names_is_kept() {
    let mut repo = squashed_parent_with_a_child();
    repo.git(&["push", "-q", "origin", "parent"]);
    let root = repo.dir.path().to_path_buf();
    repo.git_in(&root, &["clone", "-q", "--bare", "remote.git", "bare.git"]);
    repo.work = root.join("bare.git");
    let refspec = "+refs/heads/*:refs/remotes/origin/*";
    repo.git(&["config", "remote.origin.fetch", refspec]);
    repo.git(&["fetch", "-q", "origin"]);
    repo.git(&["remote", "set-head", "origin", "main"]);
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/parent"]);

    let kept = Read::of(&repo).kept("parent");

    assert_eq!(kept, Kept::BareHead);
    assert!(exists(&repo, "parent"));

    repo.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    Read::of(&repo).deleted("parent");
}

#[test]
fn rebased_parent_is_kept_until_the_child_has_caught_up() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "parent"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "-c", "child"]);
    repo.commit("three");
    repo.git(&["switch", "-q", "main"]);
    repo.commit("other");
    repo.git(&["cherry-pick", "parent~1", "parent"]);
    repo.git(&["push", "-q", "origin", "main"]);

    let read = Read::of(&repo);
    let proof = read.branch("parent").proof.as_ref().expect("proof");
    assert!(proof.commit.is_some());
    assert_eq!(read.branch("parent").label.name(), "merged");
    assert_eq!(
        built_on(read.kept("parent")),
        [Builder::Branch("child".to_string())]
    );

    repo.git(&["switch", "-q", "child"]);
    repo.git(&["rebase", "-q", "origin/main"]);
    repo.git(&["switch", "-q", "main"]);

    Read::of(&repo).deleted("parent");
}

/// `lower` <- `upper`, squashed as a whole, and `child` started on `lower`. With `more`, the
/// commit of the squash holds more, so that only a simulated merge proves the work. Without it,
/// `main` changes a file of `lower` afterwards, so that only the stack proves that one.
fn child_on_the_lower_branch_of_a_squashed_stack(more: bool) -> Fixture {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "lower"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "-c", "upper"]);
    repo.commit("three");
    repo.git(&["switch", "-q", "-c", "child", "lower"]);
    repo.commit("four");
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["merge", "-q", "--squash", "upper"]);
    if more {
        std::fs::write(repo.work.join("more"), "more").expect("write");
        repo.git(&["add", "more"]);
    }
    repo.git(&["commit", "-q", "-m", "squashed"]);
    if !more {
        std::fs::write(repo.work.join("one"), "changed").expect("write");
        repo.git(&["commit", "-q", "-am", "changed"]);
    }
    repo.git(&["push", "-q", "origin", "main"]);
    repo
}

#[test]
fn lower_branch_of_a_stack_is_kept_until_the_child_has_caught_up() {
    for more in [false, true] {
        let repo = child_on_the_lower_branch_of_a_squashed_stack(more);
        let read = Read::of(&repo);
        let label = if more { "squashed" } else { "stacked" };
        assert_eq!(read.branch("lower").label.name(), label);
        let proof = read.branch("lower").proof.as_ref().expect("proof");
        assert_eq!(proof.commit.is_none(), more, "{proof:?}");
        for name in ["lower", "upper"] {
            assert_eq!(
                built_on(read.kept(name)),
                [Builder::Branch("child".to_string())],
                "{name} {more}"
            );
        }

        repo.git(&["switch", "-q", "child"]);
        // `child` has its own `one`, and `main` changed it.
        repo.git(&[
            "merge",
            "-q",
            "-X",
            "theirs",
            "-m",
            "catch up",
            "origin/main",
        ]);
        repo.git(&["switch", "-q", "main"]);

        let read = Read::of(&repo);
        read.deleted("lower");
        read.deleted("upper");
    }
}

#[test]
fn finished_branch_that_got_new_work_counts_as_open() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "lower"]);
    repo.commit("one");
    repo.git(&["switch", "-q", "-c", "upper"]);
    repo.commit("two");
    repo.git(&["switch", "-q", "main"]);
    squash(&repo, "upper");
    let read = Read::of(&repo);
    repo.git(&["switch", "-q", "upper"]);
    repo.commit("more");
    repo.git(&["switch", "-q", "main"]);

    let kept = built_on(read.kept("lower"));

    assert_eq!(kept, [Builder::Branch("upper".to_string())]);
    assert!(exists(&repo, "lower"));
}

/// A squashed branch of two commits that is then copied to each of `names`.
fn finished_under_the_names(repo: &Fixture, names: &[&str]) -> String {
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.commit("one");
    repo.commit("two");
    repo.git(&["switch", "-q", "main"]);
    let tip = repo.git(&["rev-parse", "feat"]);
    squash(repo, "feat");
    repo.git(&["branch", "-q", "-D", "feat"]);
    for name in names {
        repo.git(&["update-ref", &format!("refs/heads/{name}"), &tip]);
    }
    tip
}

/// The variables and values in the config of the branch, as git reads them.
fn settings_of(repo: &Fixture, name: &str) -> Vec<String> {
    let prefix = format!("branch.{name}.");
    let mut command = Command::new("git");
    isolate(&mut command, repo.dir.path());
    let output = command
        .arg("-C")
        .arg(&repo.work)
        .args(["config", "--local", "--null", "--list"])
        .output()
        .expect("git");
    String::from_utf8_lossy(&output.stdout)
        .split_terminator('\0')
        .filter(|entry| entry.starts_with(&prefix))
        .map(str::to_string)
        .collect()
}

#[test]
fn odd_names_are_restored_from_a_repository_with_an_odd_path() {
    let mut repo = fixture();
    let root = repo.dir.path().to_path_buf();
    repo.git_in(&root, &["clone", "-q", "remote.git", "it's a \"$repo\""]);
    repo.work = root.join("it's a \"$repo\"");
    let names = [
        "it's",
        "say\"what\"",
        "$HOME",
        "$(touch${IFS}pwned)",
        "`touch${IFS}pwned`",
        "a;touch${IFS}pwned",
        "a&&b|c>d<e",
        "{a,b}",
        "#!x",
        "-x",
        "--force",
        "ümlaut-✓",
        "v1.0",
        "Upper.Case",
    ];
    let tip = finished_under_the_names(&repo, &names);
    for name in names {
        repo.git(&["config", &format!("branch.{name}.description"), name]);
    }

    let read = Read::of(&repo);

    for name in names {
        let refname = format!("refs/heads/{name}");
        let before = settings_of(&repo, name);
        let deleted = read.deleted(name);
        assert_eq!(repo.git(&["for-each-ref", &refname]), "", "{name}");
        assert_eq!(settings_of(&repo, name), Vec::<String>::new(), "{name}");
        restore(&repo, &deleted.restore);
        assert_eq!(repo.git(&["rev-parse", &refname]), tip, "{name}");
        assert_eq!(settings_of(&repo, name), before, "{name}");
    }
    assert!(!repo.dir.path().join("pwned").exists());
    assert!(!repo.work.join("pwned").exists());
}

#[test]
fn settings_are_restored_as_they_were() {
    let repo = fixture();
    finished_under_the_names(&repo, &["a", "a.b"]);
    let set = |variable: &str, value: &str| {
        repo.git(&["config", "--add", &format!("branch.a.{variable}"), value]);
    };
    set("merge", "refs/heads/one");
    set("merge", "refs/heads/two");
    set("remote", "origin");
    set("note", "first");
    set("note", "first");
    set("note", "");
    set("dash", "--unset-all");
    // As `git branch --edit-description` writes it.
    set("description", "see https://git.example.com/acme\n\n");
    set("padded", "  https://git.example.com/a  ");
    set("lines", "a\r\nb\n");
    // Without `=`, which means true.
    let config = repo.work.join(".git/config");
    let mut text = std::fs::read_to_string(&config).expect("config");
    text.push_str("[branch \"a\"]\n\trebase\n");
    std::fs::write(&config, text).expect("config");
    repo.git(&["config", "branch.a.b.description", "of another branch"]);
    let before = settings_of(&repo, "a");
    let rebase = repo.git(&["config", "--type=bool", "branch.a.rebase"]);

    let deleted = Read::of(&repo).deleted("a");
    assert_eq!(deleted.note, None);
    assert_eq!(deleted.upstream.as_deref(), Some("origin/two"));
    assert_eq!(
        repo.git(&["config", "branch.a.b.description"]),
        "of another branch"
    );
    restore(&repo, &deleted.restore);

    let after = settings_of(&repo, "a");
    let but_rebase = |settings: &[String]| {
        settings
            .iter()
            .filter(|entry| !entry.starts_with("branch.a.rebase"))
            .filter(|entry| !entry.starts_with("branch.a.b."))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(but_rebase(&after), but_rebase(&before));
    assert_eq!(
        repo.git(&["config", "--type=bool", "branch.a.rebase"]),
        rebase
    );
}

#[test]
fn password_of_a_url_is_in_nothing_that_is_said_of_the_branch() {
    let repo = fixture();
    finished_under_the_names(&repo, &["a"]);
    let url = "https://me:hunter2@git.example.com/acme/platform.git";
    repo.git(&["config", "branch.a.remote", url]);
    repo.git(&[
        "config",
        "branch.a.pushRemote",
        "https://hunter2@git.example.com/x",
    ]);
    repo.git(&["config", "branch.a.merge", "refs/heads/a"]);

    let deleted = Read::of(&repo).deleted("a");

    let said = format!("{deleted:?}");
    assert!(!said.contains("hunter2"), "{said}");
    let note = deleted.note.as_deref().expect("note");
    assert!(note.contains("branch.a.remote"), "{note}");
    assert!(note.contains("branch.a.pushremote"), "{note}");
    restore(&repo, &deleted.restore);
    assert_eq!(repo.git(&["config", "branch.a.merge"]), "refs/heads/a");
}

#[test]
fn protected_branch_that_is_built_on_a_squashed_one_keeps_it() {
    let repo = squashed_parent_with_a_child();
    repo.git(&["config", "workpot-git.protected", "child"]);

    let kept = Read::of(&repo).kept("parent");

    assert_eq!(
        kept.to_string(),
        "the branch child is built on its commits and without the work as it landed; \
         merge or rebase onto origin/main there first"
    );
    assert!(exists(&repo, "parent"));
}

#[test]
fn another_name_for_a_branch_is_not_work_that_is_built_on_it() {
    let repo = squashed_parent_with_a_child();
    repo.git(&["branch", "-q", "-D", "child"]);
    repo.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/parent"]);

    Read::of(&repo).deleted("parent");
}

#[test]
fn branch_that_is_gone_already_is_reported_as_kept() {
    let repo = squashed_parent_with_a_child();
    let read = Read::of(&repo);
    repo.git(&["branch", "-q", "-D", "parent"]);

    let kept = read.kept("parent");

    assert_eq!(kept, Kept::Moved { now: None });
    assert_eq!(kept.to_string(), "it is gone already");
}

#[test]
fn finished_branch_stays_when_the_open_work_cannot_be_read() {
    let repo = squashed_parent_with_a_child();
    let read = Read::of(&repo);
    std::fs::write(
        repo.work.join(".git/refs/heads/broken"),
        format!("{}\n", "1".repeat(40)),
    )
    .expect("ref");

    let outcome =
        Deleter::new(&read.repo, &read.branches, &read.listing).delete(read.branch("parent"));

    assert!(outcome.is_err(), "{outcome:?}");
    assert!(exists(&repo, "parent"));
}

/// Where the file system ignores case, `git switch A` puts `refs/heads/A` in `HEAD` for the branch
/// `a`, and `git branch -D a` does not see that it is in use.
#[test]
fn branch_that_a_worktree_names_in_another_case_is_kept() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.land("feat");
    repo.git(&["config", "core.ignorecase", "true"]);
    let path = repo.dir.path().join("tree");
    let tree = path.to_str().expect("path");
    repo.git(&["worktree", "add", "-q", "--detach", tree]);
    repo.git(&["-C", tree, "symbolic-ref", "HEAD", "refs/heads/FEAT"]);

    let kept = Read::of(&repo).kept("feat");

    assert!(matches!(kept, Kept::CheckedOut { .. }), "{kept}");
    assert!(exists(&repo, "feat"));
}

#[test]
fn setting_that_is_not_utf8_is_restored_byte_for_byte() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.land("feat");
    let config = repo.work.join(".git/config");
    let mut text = std::fs::read(&config).expect("config");
    text.extend_from_slice(b"[branch \"feat\"]\n\tdescription = \"caf\xe9\\n\"\n");
    std::fs::write(&config, text).expect("config");
    let description = || {
        let mut git = Command::new("git");
        isolate(&mut git, repo.dir.path());
        git.current_dir(&repo.work)
            .args(["config", "branch.feat.description"])
            .output()
            .expect("git")
            .stdout
    };
    let before = description();

    let deleted = Read::of(&repo).deleted("feat");

    restore(&repo, &deleted.restore);
    assert_eq!(description(), before);
}
