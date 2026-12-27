//! The labels of local branches, and what protects a branch from being listed.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, REPO_ENV, environment};
use std::sync::Once;
use std::time::Duration;
use workpot_git::Error;
use workpot_git::branches::Branches;
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::leftovers::{Label, Listing, list};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

/// The library runs git with the environment of this process.
fn fixture() -> Fixture {
    static ISOLATE: Once = Once::new();
    ISOLATE.call_once(|| {
        let home = tempfile::tempdir().expect("tempdir").keep();
        // SAFETY: every test starts here, so no other test reads the environment meanwhile.
        unsafe {
            for name in REPO_ENV {
                std::env::remove_var(name);
            }
            for (name, value) in environment(&home) {
                std::env::set_var(name, value);
            }
        }
    });
    Fixture::new()
}

fn fetch(repo: &Repo) -> Vec<String> {
    let patience = Patience {
        limit: Duration::from_secs(60),
        wanted: &|| true,
    };
    let unfetched = fetch_all(repo, Asking::Nobody(patience)).expect("fetch");
    unfetched.into_iter().map(|failed| failed.remote).collect()
}

fn listing(fixture: &Fixture) -> Listing {
    let repo = Repo::discover(&fixture.work).expect("repo");
    assert_eq!(fetch(&repo), Vec::<String>::new());
    list(&repo, &Branches::read(&repo, &[]).expect("branches"))
}

fn labels(fixture: &Fixture) -> Vec<(String, &'static str)> {
    let listing = listing(fixture);
    assert!(listing.skipped.is_empty(), "{:?}", listing.skipped);
    listing
        .branches
        .into_iter()
        .map(|branch| (branch.name, branch.label.name()))
        .collect()
}

fn expected<'a>(labels: &[(&str, &'a str)]) -> Vec<(String, &'a str)> {
    labels
        .iter()
        .map(|(name, label)| ((*name).to_string(), *label))
        .collect()
}

#[test]
fn each_branch_gets_one_label() {
    let repo = fixture();
    repo.branch_with_commit("merged");
    repo.land("merged");
    repo.branch_with_commit("gone");
    repo.git(&["push", "-q", "-u", "origin", "gone"]);
    repo.delete_on_remote("gone");
    repo.git(&["branch", "new"]);
    repo.branch_with_commit("local");
    repo.branch_with_commit("tracked");
    repo.git(&["push", "-q", "-u", "origin", "tracked"]);

    assert_eq!(
        labels(&repo),
        expected(&[
            ("gone", "gone"),
            ("local", "local"),
            ("merged", "merged"),
            ("new", "new"),
            ("tracked", "tracked"),
        ])
    );
}

#[test]
fn branch_that_was_amended_or_rebased_before_it_landed_is_merged() {
    let repo = fixture();
    repo.branch_with_commit("amended");
    repo.git(&["switch", "-q", "amended"]);
    repo.git(&["commit", "-q", "--amend", "-m", "better"]);
    repo.git(&["switch", "-q", "main"]);
    repo.land("amended");
    repo.branch_with_commit("rebased");
    repo.commit("meanwhile");
    repo.git(&["rebase", "-q", "main", "rebased"]);
    repo.git(&["switch", "-q", "main"]);
    repo.land("rebased");

    assert_eq!(
        labels(&repo),
        expected(&[("amended", "merged"), ("rebased", "merged")])
    );
}

#[test]
fn branch_that_was_only_fast_forwarded_is_new() {
    let repo = fixture();
    repo.git(&["branch", "forwarded"]);
    repo.commit("meanwhile");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "forwarded"]);
    repo.git(&["merge", "-q", "--ff-only", "main"]);

    assert_eq!(labels(&repo), expected(&[("forwarded", "new")]));
}

#[test]
fn branch_that_was_taken_off_its_work_says_what_it_was() {
    let repo = fixture();
    repo.branch_with_commit("reset");
    repo.branch_with_commit("forced");
    let reset = repo.git(&["rev-parse", "reset"]);
    let forced = repo.git(&["rev-parse", "forced"]);
    repo.git(&["switch", "-q", "reset"]);
    repo.git(&["reset", "-q", "--hard", "main"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["branch", "-f", "forced", "main"]);

    let dropped: Vec<_> = listing(&repo)
        .branches
        .into_iter()
        .map(|branch| match branch.label {
            Label::New { dropped } => (branch.name, dropped.map(|id| id.to_string())),
            other => panic!("{}: {other:?}", branch.name),
        })
        .collect();

    assert_eq!(
        dropped,
        [
            ("forced".to_string(), Some(forced)),
            ("reset".to_string(), Some(reset))
        ]
    );
}

#[test]
fn branch_whose_work_was_forced_off_in_another_way_is_kept() {
    let repo = fixture();
    for name in ["fetched", "pushed", "updated"] {
        repo.branch_with_commit(name);
    }
    repo.commit("meanwhile");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["fetch", "-q", ".", "+main:fetched"]);
    repo.git(&["push", "-q", ".", "+main:pushed"]);
    repo.git(&["update-ref", "refs/heads/updated", "main"]);

    assert_eq!(
        labels(&repo),
        expected(&[("fetched", "new"), ("pushed", "new"), ("updated", "new")])
    );
}

#[test]
fn branch_that_a_pull_rebased_before_it_landed_is_merged() {
    let repo = fixture();
    repo.branch_with_commit("pulled");
    repo.commit("meanwhile");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "pulled"]);
    repo.git(&["pull", "-q", "--rebase", "origin", "main"]);
    repo.git(&["switch", "-q", "main"]);
    repo.land("pulled");

    assert_eq!(labels(&repo), expected(&[("pulled", "merged")]));
}

#[test]
fn copy_of_a_branch_has_no_work_of_its_own() {
    let repo = fixture();
    repo.commit("on-main");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["branch", "-c", "main", "copy"]);

    assert_eq!(labels(&repo), expected(&[("copy", "new")]));
}

#[test]
fn reset_that_took_off_only_landed_work_does_not_hide_the_work_of_the_branch() {
    let repo = fixture();
    repo.branch_with_commit("landed");
    repo.land("landed");
    repo.git(&["switch", "-q", "landed"]);
    repo.git(&["reset", "-q", "--hard", "main"]);

    assert_eq!(labels(&repo), expected(&[("landed", "merged")]));
}

#[test]
fn branch_without_unlanded_commits_and_without_its_upstream_is_merged() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "pushed", "main"]);
    repo.git(&["push", "-q", "-u", "origin", "pushed"]);
    repo.git(&["switch", "-q", "main"]);
    repo.delete_on_remote("pushed");

    assert_eq!(labels(&repo), expected(&[("pushed", "merged")]));
}

#[test]
fn pushed_branch_without_commits_is_new_while_its_upstream_exists() {
    let repo = fixture();
    repo.git(&["branch", "empty"]);
    repo.git(&["push", "-q", "-u", "origin", "empty"]);

    assert_eq!(labels(&repo), expected(&[("empty", "new")]));
}

#[test]
fn branch_that_was_taken_off_its_work_is_kept_without_its_upstream() {
    let repo = fixture();
    repo.branch_with_commit("abandoned");
    repo.git(&["push", "-q", "-u", "origin", "abandoned"]);
    repo.delete_on_remote("abandoned");
    repo.git(&["switch", "-q", "abandoned"]);
    repo.git(&["reset", "-q", "--hard", "main"]);
    repo.git(&["switch", "-q", "main"]);

    assert_eq!(labels(&repo), expected(&[("abandoned", "new")]));
}

#[test]
fn renamed_branch_keeps_the_work_that_it_had() {
    let repo = fixture();
    repo.branch_with_commit("before");
    repo.land("before");
    repo.git(&["branch", "-m", "before", "after"]);

    assert_eq!(labels(&repo), expected(&[("after", "merged")]));
}

#[test]
fn default_branch_is_a_target_on_its_own_remote_only() {
    let repo = fixture();
    repo.git(&["push", "-q", "origin", "main:develop"]);
    repo.git(&["remote", "set-head", "origin", "develop"]);
    repo.git_in(
        repo.dir.path(),
        &["clone", "-q", "--bare", "remote.git", "fork.git"],
    );
    repo.git(&["remote", "add", "fork", "../fork.git"]);
    repo.branch_with_commit("on-default");
    repo.git(&["push", "-q", "origin", "on-default:develop"]);
    repo.branch_with_commit("same-name-elsewhere");
    repo.git(&["push", "-q", "-f", "fork", "same-name-elsewhere:develop"]);

    assert_eq!(
        labels(&repo),
        expected(&[("on-default", "merged"), ("same-name-elsewhere", "local")])
    );
}

#[test]
fn work_in_a_local_main_has_not_landed() {
    let repo = fixture();
    repo.commit("only-here");
    repo.git(&["branch", "copy"]);

    assert_eq!(labels(&repo), expected(&[("copy", "local")]));
}

#[test]
fn work_on_a_remote_that_is_not_configured_has_not_landed() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.git(&["update-ref", "refs/remotes/stale/main", "feat"]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn another_name_for_a_branch_is_not_listed() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/feat"]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn upstream_of_another_name_is_not_the_own_one() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "feat", "origin/main"]);
    repo.commit("work");
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "feat@{upstream}"]),
        "origin/main"
    );

    let listed = listing(&repo).branches;

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label, Label::Local);
    assert_eq!(listed[0].own_upstream, None);
}

#[test]
fn protected_branches_are_not_listed() {
    let repo = fixture();
    repo.git(&["switch", "-q", "-c", "develop"]);
    repo.git(&["push", "-q", "origin", "develop"]);
    repo.git_in(
        &repo.remote,
        &["symbolic-ref", "HEAD", "refs/heads/develop"],
    );
    repo.git(&["remote", "set-head", "origin", "develop"]);
    for name in ["master", "release/1.0/fix", "keep/this", "of-the-host"] {
        repo.git(&["branch", name]);
    }
    repo.git(&["config", "workpot-git.protected", "keep/*"]);
    repo.git(&["config", "--add", "workpot-git.protected", "unused"]);
    repo.git(&["branch", "other"]);
    // The name of a target is protected, also when the target is a configured one.
    repo.git(&["push", "-q", "origin", "main:integration"]);
    repo.git(&["config", "workpot-git.target", "integration"]);
    repo.git(&["branch", "integration"]);

    let found = Repo::discover(&repo.work).expect("repo");
    let branches = Branches::read(&found, &["of-the-host".to_string()]).expect("branches");
    let names: Vec<_> = list(&found, &branches)
        .branches
        .into_iter()
        .map(|branch| branch.name)
        .collect();

    assert_eq!(names, ["other"]);
}

#[test]
fn configured_target_is_where_work_lands_on_any_remote() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.git(&["push", "-q", "origin", "feat:integration"]);
    assert_eq!(labels(&repo), expected(&[("feat", "local")]));

    repo.git(&["config", "workpot-git.target", "integration"]);

    assert_eq!(labels(&repo), expected(&[("feat", "merged")]));
}

#[test]
fn pattern_that_cannot_be_used_stops() {
    let repo = fixture();
    repo.git(&["config", "workpot-git.protected", "["]);
    let found = Repo::discover(&repo.work).expect("repo");

    let error = Branches::read(&found, &[]).expect_err("pattern");

    assert!(matches!(error, Error::Pattern { .. }), "{error}");
}

#[test]
fn local_tag_stays_when_the_user_prunes_tags() {
    let repo = fixture();
    repo.git(&["config", "fetch.pruneTags", "true"]);
    repo.git(&["config", "fetch.prune", "true"]);
    repo.git(&["config", "remote.origin.pruneTags", "true"]);
    repo.git(&["tag", "mine"]);

    listing(&repo);

    assert_eq!(repo.git(&["tag"]), "mine");
}

#[test]
fn remote_that_would_prune_local_branches_is_not_fetched() {
    let repo = fixture();
    repo.git(&["branch", "mirror/only-here"]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "+refs/heads/*:refs/heads/mirror/*",
    ]);
    let found = Repo::discover(&repo.work).expect("repo");

    assert_eq!(fetch(&found), ["origin"]);
    assert!(
        !repo
            .git(&["branch", "--list", "mirror/only-here"])
            .is_empty()
    );
}

#[test]
fn remote_that_cannot_be_reached_leaves_the_last_known_refs() {
    let repo = fixture();
    repo.git(&["remote", "add", "away", "../nowhere.git"]);
    repo.branch_with_commit("feat");
    let found = Repo::discover(&repo.work).expect("repo");

    assert_eq!(fetch(&found), ["away"]);
    let branches = Branches::read(&found, &[]).expect("branches");
    assert_eq!(list(&found, &branches).branches.len(), 1);
}

#[test]
fn deleted_upstream_of_another_name_says_nothing_about_a_branch() {
    let repo = fixture();
    repo.git(&["push", "-q", "origin", "main:shared"]);
    repo.git(&["fetch", "-q"]);
    repo.git(&["branch", "-q", "--track", "empty", "origin/shared"]);
    repo.git(&["switch", "-q", "--track", "-c", "working", "origin/shared"]);
    repo.commit("work");
    repo.delete_on_remote("shared");

    // Neither `merged`, which would delete it, nor `gone`.
    assert_eq!(
        labels(&repo),
        expected(&[("empty", "new"), ("working", "local")])
    );
}

#[test]
fn commit_after_a_reset_counts_as_work_again() {
    let repo = fixture();
    repo.branch_with_commit("again");
    repo.git(&["switch", "-q", "again"]);
    repo.git(&["reset", "-q", "--hard", "main"]);
    repo.commit("second-try");
    repo.git(&["switch", "-q", "main"]);
    repo.land("again");

    assert_eq!(labels(&repo), expected(&[("again", "merged")]));
}

#[test]
fn reset_off_commits_that_are_gone_by_now_keeps_the_branch() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.land("feat");
    repo.git(&["switch", "-q", "feat"]);
    repo.commit("thrown-away");
    let thrown_away = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["reset", "-q", "--hard", "HEAD~1"]);
    repo.git(&["switch", "-q", "main"]);
    let (folder, file) = thrown_away.split_at(2);
    std::fs::remove_file(repo.work.join(".git/objects").join(folder).join(file))
        .expect("remove the commit");

    // Without the reset it would be `merged`, for the commit that landed.
    let listed = listing(&repo).branches;

    assert_eq!(listed[0].label.name(), "new", "{:?}", listed[0]);
}

#[test]
fn branch_whose_history_cannot_be_read_is_skipped() {
    let repo = fixture();
    repo.branch_with_commit("whole");
    repo.branch_with_commit("broken");
    let first = repo.git(&["rev-parse", "broken"]);
    repo.git(&["switch", "-q", "broken"]);
    repo.commit("second");
    repo.git(&["switch", "-q", "main"]);
    let (folder, file) = first.split_at(2);
    std::fs::remove_file(repo.work.join(".git/objects").join(folder).join(file))
        .expect("remove the commit");
    let found = Repo::discover(&repo.work).expect("repo");

    let listing = list(&found, &Branches::read(&found, &[]).expect("branches"));

    let skipped: Vec<_> = listing.skipped.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(skipped, ["broken"]);
    assert_eq!(listing.branches.len(), 1);
    assert_eq!(listing.branches[0].name, "whole");
}

#[test]
fn every_remote_counts_also_one_with_a_slash_in_its_name() {
    let repo = fixture();
    repo.git_in(
        repo.dir.path(),
        &["clone", "-q", "--bare", "remote.git", "fork.git"],
    );
    repo.git(&["remote", "add", "team/fork", "../fork.git"]);
    repo.branch_with_commit("landed-on-fork");
    repo.git(&["push", "-q", "team/fork", "landed-on-fork:release/2"]);
    repo.branch_with_commit("on-fork");
    repo.git(&["push", "-q", "-u", "team/fork", "on-fork"]);
    repo.branch_with_commit("gone-from-fork");
    repo.git(&["push", "-q", "-u", "team/fork", "gone-from-fork"]);
    repo.git_in(
        &repo.dir.path().join("fork.git"),
        &["branch", "-q", "-D", "gone-from-fork"],
    );

    let listed: Vec<_> = listing(&repo)
        .branches
        .into_iter()
        .map(|b| (b.name, b.label.name(), b.own_upstream))
        .collect();

    let upstream = |name: &str| Some(format!("team/fork/{name}"));
    assert_eq!(
        listed,
        [
            (
                "gone-from-fork".to_string(),
                "gone",
                upstream("gone-from-fork")
            ),
            ("landed-on-fork".to_string(), "merged", None),
            ("on-fork".to_string(), "tracked", upstream("on-fork")),
        ]
    );
}

#[test]
fn linked_worktree_and_bare_repository_are_judged_as_well() {
    let repo = fixture();
    repo.branch_with_commit("landed");
    repo.land("landed");
    repo.branch_with_commit("open");
    repo.git(&["worktree", "add", "-q", "../linked", "open"]);

    let linked = Repo::discover(&repo.dir.path().join("linked")).expect("repo");
    assert!(linked.git_dir().ends_with(".git/worktrees/linked"));
    assert!(
        linked
            .work_tree()
            .is_some_and(|tree| tree.ends_with("linked"))
    );
    let branches = Branches::read(&linked, &[]).expect("branches");
    let names = |repo: &Repo, branches: &Branches| -> Vec<(String, &str)> {
        let listed = list(repo, branches).branches.into_iter();
        listed.map(|b| (b.name, b.label.name())).collect()
    };
    assert_eq!(
        names(&linked, &branches),
        expected(&[("landed", "merged"), ("open", "local")])
    );

    repo.git_in(
        repo.dir.path(),
        &["clone", "-q", "--bare", "work", "bare.git"],
    );
    let folder = repo.dir.path().join("bare.git");
    repo.git_in(&folder, &["remote", "set-url", "origin", "../remote.git"]);
    repo.git_in(
        &folder,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    let bare = Repo::discover(&folder).expect("repo");
    assert_eq!(bare.work_tree(), None);
    assert_eq!(fetch(&bare), Vec::<String>::new());
    let branches = Branches::read(&bare, &[]).expect("branches");
    // The clone has no reflogs.
    assert_eq!(
        names(&bare, &branches),
        expected(&[("landed", "new"), ("open", "local")])
    );
}

#[test]
fn later_commands_do_not_inherit_where_the_repo_was_looked_for() {
    let repo = fixture();
    let found = Repo::discover(&repo.work).expect("repo");

    for command in [found.git(), found.git_for_the_user()] {
        for name in ["GIT_DIR", "GIT_WORK_TREE"] {
            let removed = command
                .get_envs()
                .any(|(key, value)| key == name && value.is_none());
            assert!(removed, "{name}");
        }
    }
    let takes_the_terminal =
        |command: std::process::Command| command.get_envs().any(|(key, _)| key == "GPG_TTY");
    assert!(takes_the_terminal(found.git()));
    assert!(!takes_the_terminal(found.git_for_the_user()));
}

#[test]
fn fetch_for_a_user_prunes_and_says_what_failed() {
    let repo = fixture();
    repo.branch_with_commit("feat");
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    repo.delete_on_remote("feat");
    repo.git(&["remote", "add", "away", "../nowhere.git"]);
    repo.git(&["tag", "mine"]);
    repo.git(&["config", "fetch.pruneTags", "true"]);
    let found = Repo::discover(&repo.work).expect("repo");

    let unfetched = fetch_all(&found, Asking::User).expect("fetch");

    let failed: Vec<_> = unfetched.iter().map(|f| f.remote.as_str()).collect();
    assert_eq!(failed, ["away"]);
    assert_eq!(repo.git(&["branch", "-r", "--list", "origin/feat"]), "");
    assert_eq!(repo.git(&["tag"]), "mine");
}

#[test]
fn repo_that_cannot_be_judged_stops_and_says_what_to_do() {
    let repo = fixture();
    repo.commit("more");
    repo.git(&["push", "-q", "origin", "main"]);
    let url = format!("file://{}", repo.remote.display());
    repo.git_in(
        repo.dir.path(),
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let shallow = Repo::discover(&repo.dir.path().join("shallow")).map(|_| ());
    let error = shallow.expect_err("shallow").to_string();
    assert!(error.contains("git fetch --unshallow"), "{error}");

    repo.git(&["remote", "rename", "origin", "other"]);
    repo.git(&["update-ref", "-d", "refs/remotes/other/main"]);
    let found = Repo::discover(&repo.work).expect("repo");
    let error = Branches::read(&found, &[]).expect_err("no target");
    assert!(matches!(error, Error::NoTarget), "{error}");

    repo.git(&["remote", "remove", "other"]);
    let error = Branches::read(&found, &[]).expect_err("no remote");
    assert!(error.to_string().contains("git remote add"), "{error}");
}
