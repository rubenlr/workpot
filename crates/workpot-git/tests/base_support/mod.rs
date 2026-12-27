//! What the tests of `base` share: asking for a base, and building stacks of branches.

#![allow(dead_code)]

use crate::common::{Fixture, isolate};
use std::process::Command;
use workpot_git::base::{Answer, Base, Finder, Found, Kinship, Reason};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;

pub fn find_with(fixture: &Fixture, revision: &str, explicit: Option<&str>) -> Found {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");
    let found = finder.find(revision, explicit).expect("find");
    assert!(found.unjudged.is_empty(), "{:?}", found.unjudged);
    found
}

pub fn find(fixture: &Fixture, revision: &str) -> Found {
    find_with(fixture, revision, None)
}

pub fn base_of(fixture: &Fixture, revision: &str) -> Base {
    match find(fixture, revision).answer {
        Answer::Base(base) => base,
        other => panic!("{revision}: {other:?}"),
    }
}

/// The base, the fork commit as a revision, and the reason.
#[track_caller]
pub fn assert_base(fixture: &Fixture, revision: &str, name: &str, fork: &str, reason: &Reason) {
    let base = base_of(fixture, revision);
    assert_eq!(
        (base.name.as_str(), base.fork.to_string(), &base.reason),
        (name, rev(fixture, fork), reason),
        "base of {revision}"
    );
}

pub fn candidates(fixture: &Fixture, revision: &str) -> Vec<String> {
    match find(fixture, revision).answer {
        Answer::Ambiguous(candidates) => candidates.into_iter().map(|c| c.name).collect(),
        other => panic!("{revision}: {other:?}"),
    }
}

pub fn rev(fixture: &Fixture, revision: &str) -> String {
    fixture.git(&["rev-parse", &format!("{revision}^{{commit}}")])
}

pub fn switch(fixture: &Fixture, name: &str) {
    fixture.git(&["switch", "-q", name]);
}

pub fn create(fixture: &Fixture, name: &str, from: &str) {
    fixture.git(&["switch", "-q", "-c", name, from]);
}

/// As a clone has it: nothing says where a branch came from.
pub fn forget_reflogs(fixture: &Fixture) {
    std::fs::remove_dir_all(fixture.work.join(".git/logs")).expect("logs");
}

/// A commit on `main`, pushed.
pub fn advance_main(fixture: &Fixture, file: &str) {
    switch(fixture, "main");
    fixture.commit(file);
    fixture.git(&["push", "-q", "origin", "main"]);
}

/// `parent` with `p1` and `p2`, and `child` from `parent` with `c1`.
pub fn stack(fixture: &Fixture) {
    create(fixture, "parent", "main");
    fixture.commit("p1");
    fixture.commit("p2");
    create(fixture, "child", "HEAD");
    fixture.commit("c1");
}

pub const CREATED: Reason = Reason::Parent(Kinship::CreatedFrom);
pub const CONTAINED: Reason = Reason::Parent(Kinship::Contained);

/// Ambiguous, between these branches.
#[track_caller]
pub fn assert_ambiguous(fixture: &Fixture, revision: &str, names: &[&str]) {
    assert_eq!(
        candidates(fixture, revision),
        names,
        "candidates of {revision}"
    );
}

/// The base and the reason, after the finished parents `passed`.
#[track_caller]
pub fn assert_past(
    fixture: &Fixture,
    revision: &str,
    passed: &[&str],
    name: &str,
    fork: &str,
    reason: &Reason,
) {
    assert_base(fixture, revision, name, fork, reason);
    assert_eq!(base_of(fixture, revision).finished, passed, "{revision}");
}

/// A commit with an author date of its own, so that no other commit can pass for it.
pub fn commit_at(fixture: &Fixture, file: &str, day: u8) {
    std::fs::write(fixture.work.join(file), file).expect("write");
    fixture.git(&["add", "--", file]);
    let date = format!("--date=2001-02-{day:02}T03:04:05Z");
    fixture.git(&["commit", "-q", &date, "-m", file]);
}

/// Git itself, on a copy: rebasing `revision` onto the base, after the fork commit, replays
/// exactly `own`.
#[track_caller]
pub fn assert_replays(fixture: &Fixture, revision: &str, own: &[&str]) {
    let base = base_of(fixture, revision);
    let tip = rev(fixture, revision);
    let copy = fixture.dir.path().join("replay");
    let _ = std::fs::remove_dir_all(&copy);
    let copied = Command::new("cp")
        .arg("-R")
        .arg(&fixture.work)
        .arg(&copy)
        .status()
        .expect("cp");
    assert!(copied.success());
    fixture.git_in(&copy, &["switch", "-q", "--detach", &tip]);
    let onto = base.tip.to_string();
    fixture.git_in(
        &copy,
        &["rebase", "-q", "--onto", &onto, &base.fork.to_string()],
    );
    let range = format!("{onto}..HEAD");
    let replayed = fixture.git_in(&copy, &["log", "--reverse", "--format=%s", &range]);
    assert_eq!(
        replayed.lines().collect::<Vec<_>>(),
        own,
        "replayed by {revision}"
    );
}

/// Git, where the command may fail, such as a rebase with a conflict.
pub fn try_git(fixture: &Fixture, args: &[&str]) -> bool {
    let mut command = Command::new("git");
    isolate(&mut command, fixture.dir.path());
    command
        .arg("-C")
        .arg(&fixture.work)
        .args(args)
        .output()
        .expect("git")
        .status
        .success()
}

/// `upstream` as a second remote of the same repository.
pub fn add_upstream(fixture: &Fixture) {
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "--bare", "remote.git", "up.git"]);
    fixture.git(&["remote", "add", "upstream", "../up.git"]);
    fixture.git(&["fetch", "-q", "upstream"]);
}
