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
fn work_in_a_local_main_has_not_landed() {
    let repo = fixture();
    repo.commit("only-here");
    repo.git(&["branch", "copy"]);

    assert_eq!(labels(&repo), expected(&[("copy", "local")]));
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
    repo.git(&["branch", "only-here"]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "+refs/heads/*:refs/heads/*",
    ]);
    let found = Repo::discover(&repo.work).expect("repo");

    assert_eq!(fetch(&found), ["origin"]);
    assert!(!repo.git(&["branch", "--list", "only-here"]).is_empty());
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
