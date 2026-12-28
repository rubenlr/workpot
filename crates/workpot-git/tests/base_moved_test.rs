//! A branch that was moved since it was created, and a source that only has the name it had: what
//! `base` must not answer without a doubt. And histories that are deep.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture, isolate};
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};
use workpot_git::base::{Doubt, Note};

/// `release/2.0`, cut from `main` with a commit of its own.
fn release(fixture: &Fixture) {
    create(fixture, "release/2.0", "main");
    fixture.commit("r1");
    fixture.git(&["push", "-q", "origin", "release/2.0"]);
}

/// `feat` from `origin/main`, with `release/2.0` there to be moved to.
fn feature(fixture: &Fixture) {
    release(fixture);
    fixture.git(&["switch", "-q", "--no-track", "-c", "feat", "origin/main"]);
}

#[track_caller]
fn assert_moved(fixture: &Fixture, revision: &str, names: &[&str]) {
    let graph = graph(fixture, revision);
    assert_eq!(graph.ambiguous.len(), 1, "{graph:#?}");
    assert_eq!(graph.ambiguous[0].doubt, Doubt::Source, "{graph:#?}");
    let candidates: Vec<&str> = graph.ambiguous[0]
        .candidates
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(candidates, names, "{graph:#?}");
}

const BOTH: [&str; 2] = ["origin/main", "origin/release/2.0"];

#[test]
fn a_branch_that_was_rebased_onto_a_release_is_in_doubt() {
    for own_work in [true, false] {
        let fixture = fixture();
        feature(&fixture);
        if own_work {
            fixture.commit("own");
        }
        fixture.git(&["rebase", "-q", "origin/release/2.0"]);

        assert_moved(&fixture, "feat", &BOTH);
    }
}

#[test]
fn a_branch_that_was_reset_to_a_release_is_in_doubt() {
    let fixture = fixture();
    feature(&fixture);
    fixture.git(&["reset", "-q", "--hard", "origin/release/2.0"]);
    fixture.commit("own");

    assert_moved(&fixture, "feat", &BOTH);
}

#[test]
fn a_pull_with_rebase_from_a_release_is_a_move_too() {
    let fixture = fixture();
    feature(&fixture);
    fixture.commit("own");
    fixture.git(&["pull", "-q", "--rebase", "origin", "release/2.0"]);

    assert_moved(&fixture, "feat", &BOTH);
}

#[test]
fn a_branch_that_was_rebased_onto_a_branch_on_its_source_is_in_doubt() {
    let fixture = fixture();
    create(&fixture, "p1", "main");
    fixture.commit("a");
    create(&fixture, "child", "p1");
    fixture.commit("own");
    create(&fixture, "p2", "p1");
    fixture.commit("b");
    switch(&fixture, "child");
    fixture.git(&["rebase", "-q", "p2"]);

    assert_moved(&fixture, "child", &["p1", "p2"]);
}

/// The usual ways of catching up move a branch along its base: no doubt.
#[test]
fn a_branch_that_was_moved_along_its_source_keeps_it() {
    let fixture = fixture();
    feature(&fixture);
    fixture.commit("own");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);
    advance_main(&fixture, "m1");
    switch(&fixture, "feat");
    fixture.git(&["rebase", "-q", "origin/main"]);
    fixture.git(&["branch", "backup"]);
    assert_eq!(base_of(&fixture, "feat").name, "origin/main");

    // What a colleague pushed comes in with a pull that rebases.
    fixture.git(&["push", "-q", "-f", "origin", "feat"]);
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    let other = root.join("other");
    fixture.git_in(&other, &["switch", "-q", "feat"]);
    fixture.git_in(&other, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    fixture.git_in(&other, &["push", "-q"]);
    fixture.commit("mine");
    fixture.git(&["pull", "-q", "--rebase"]);
    assert_eq!(base_of(&fixture, "feat").name, "origin/main");

    // Commits of R that it takes away again are still its own.
    fixture.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(base_of(&fixture, "feat").name, "origin/main");
}

/// `child` from `feat`, then `feat` is deleted and another branch gets its name.
fn namesake(fixture: &Fixture, parent_commit: bool, child_commit: bool) {
    create(fixture, "feat", "main");
    if parent_commit {
        commit_at(fixture, "f1", 1);
    }
    create(fixture, "child", "feat");
    if child_commit {
        commit_at(fixture, "c1", 2);
    }
    switch(fixture, "main");
    fixture.git(&["branch", "-q", "-D", "feat"]);
    // A later second than that of `child`: the reflogs have no finer time.
    let later = std::time::Duration::from_millis(1100);
    std::thread::sleep(later);
    create(fixture, "feat", "main");
    commit_at(fixture, "unrelated", 3);
}

#[test]
fn a_new_branch_under_the_name_of_a_deleted_source_is_not_the_source() {
    for child_commit in [true, false] {
        let fixture = fixture();
        namesake(&fixture, true, child_commit);

        let graph = assert_bases(&fixture, "child", &["origin/main"], &["origin/main"]);
        let gone = Note::SourceGone {
            name: "feat".to_string(),
        };
        assert_eq!(graph.notes, [gone], "{graph:#?}");
    }
}

/// The source had no commit of its own, so the new branch has the commit that R started at.
#[test]
fn a_new_branch_is_not_the_source_that_stood_on_a_target() {
    let fixture = fixture();
    namesake(&fixture, false, true);

    assert_eq!(base_of(&fixture, "child").name, "origin/main");
}

/// Each `git pull` of two people who work on one branch can nest the merge before it.
#[test]
fn merges_of_the_own_upstream_inside_each_other_do_not_overflow_the_stack() {
    const DEPTH: usize = 4000;
    let fixture = fixture();
    let mut stream = String::from("feature done\n");
    let mut mark = 0;
    let mut commit = |branch: &str, message: &str, parents: [String; 2]| {
        mark += 1;
        let _ = writeln!(stream, "commit refs/heads/{branch}\nmark :{mark}");
        let _ = writeln!(stream, "committer T <t@example.com> {mark} +0000");
        let _ = writeln!(stream, "data {}\n{message}", message.len());
        for (at, parent) in parents.iter().filter(|p| !p.is_empty()).enumerate() {
            let line = if at == 0 { "from" } else { "merge" };
            let _ = writeln!(stream, "{line} {parent}");
        }
        format!(":{mark}")
    };
    let main = "refs/heads/main^0".to_string();
    let mut tip = commit("side", "a", [main.clone(), String::new()]);
    let mut other = commit("upstream", "b", [main, String::new()]);
    for _ in 0..DEPTH {
        let message = "Merge remote-tracking branch 'origin/feat' into feat";
        tip = commit("side", message, [other.clone(), tip]);
        other = commit("upstream", "b", [other, String::new()]);
    }
    let _ = writeln!(stream, "reset refs/heads/feat\nfrom {tip}\n\ndone");

    let mut import = Command::new("git");
    isolate(&mut import, fixture.dir.path());
    let mut child = import
        .arg("-C")
        .arg(&fixture.work)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("git");
    let mut input = child.stdin.take().expect("stdin");
    input.write_all(stream.as_bytes()).expect("write");
    drop(input);
    assert!(child.wait().expect("git").success());
    fixture.git(&["branch", "-q", "-D", "side", "upstream"]);

    let name = within_a_minute(move || base_of(&fixture, "feat").name);
    assert_eq!(name, "origin/main");
}
