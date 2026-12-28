//! What each way of changing a branch leaves in the reflog of real git, and what `base` makes of
//! it: an amend or a rebase replaces commits, every other move takes them off the branch.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture};
use workpot_git::base::Reason;

/// `parent` with `p1` and `p2` and `child` with `c1` on top, each commit with an author date of
/// its own; then `main` moves on. `parent` is checked out.
fn moved_on(fixture: &Fixture) {
    create(fixture, "parent", "main");
    commit_at(fixture, "p1", 1);
    commit_at(fixture, "p2", 2);
    create(fixture, "child", "HEAD");
    commit_at(fixture, "c1", 3);
    switch(fixture, "main");
    commit_at(fixture, "m1", 4);
    fixture.git(&["push", "-q", "origin", "main"]);
    switch(fixture, "parent");
}

/// `git rebase -i main` on the branch that is checked out, with `edit` as a `sed` command for the
/// list of commits.
fn edit_history(fixture: &Fixture, edit: &str) {
    let editor = format!("sequence.editor=sed -i.bak -e '{edit}'");
    fixture.git(&[
        "-c",
        "core.editor=true",
        "-c",
        &editor,
        "rebase",
        "-q",
        "-i",
        "main",
    ]);
}

/// `GIT_SEQUENCE_EDITOR` would win over the config.
fn assert_editor_is_free() {
    assert!(std::env::var_os("GIT_SEQUENCE_EDITOR").is_none());
}

/// The parent is still known, and only the work of the child is replayed.
#[track_caller]
fn assert_still_the_parent(fixture: &Fixture) {
    assert_base(fixture, "child", "parent", "child~1", &CREATED);
    assert_replays(fixture, "child", &["c1"]);
}

#[test]
fn a_parent_with_a_commit_folded_into_another_is_still_the_parent() {
    for command in ["fixup", "squash"] {
        let fixture = fixture();
        moved_on(&fixture);
        assert_editor_is_free();
        edit_history(&fixture, &format!("2s/^pick/{command}/"));

        assert_still_the_parent(&fixture);
    }
}

/// The parent dropped `p1` and replayed `p2`: the child's `p1` counts as the parent's, as the
/// plan has it for what a rebase has rewritten.
#[test]
fn a_parent_that_dropped_a_commit_in_a_rebase_is_still_the_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    assert_editor_is_free();
    edit_history(&fixture, "1d");

    assert_still_the_parent(&fixture);
}

/// Only taking the last commit away rewrites nothing: it stays with the child.
#[test]
fn a_commit_that_a_rebase_only_removed_stays_with_the_child() {
    let fixture = fixture();
    moved_on(&fixture);
    assert_editor_is_free();
    let editor = "sequence.editor=sed -i.bak -e '/ p2$/d'";
    fixture.git(&["-c", editor, "rebase", "-q", "-i", "main~1"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);
    assert_replays(&fixture, "child", &["p2", "c1"]);
}

#[test]
fn a_parent_moved_by_pull_rebase_is_still_the_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    // Somebody else rebases the branch on the host.
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    let other = root.join("other");
    fixture.git_in(&other, &["switch", "-q", "parent"]);
    fixture.git_in(&other, &["rebase", "-q", "origin/main"]);
    fixture.git_in(&other, &["push", "-q", "-f", "origin", "parent"]);
    fixture.git(&["pull", "-q", "--rebase"]);
    let log = fixture.git(&["reflog", "show", "--format=%gs", "parent"]);
    assert!(log.starts_with("pull -q --rebase (finish)"), "{log}");

    assert_still_the_parent(&fixture);
}

#[test]
fn a_parent_that_was_only_fast_forwarded_by_a_rebase_is_still_the_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    create(&fixture, "more", "parent");
    commit_at(&fixture, "x1", 5);
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "more"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
}

/// A new commit keeps nothing of the old one: without the author date, the rebase is taken for a
/// move, and the child keeps the commits. The parent stays its base.
#[test]
fn a_rebase_that_resets_the_author_date_gives_no_wrong_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    fixture.git(&["rebase", "-q", "--reset-author-date", "main"]);

    assert_base(&fixture, "child", "parent", "child~3", &CREATED);
    // Git leaves out `p1` and `p2`: the parent has the same changes.
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn a_rebase_onto_other_work_that_replays_nothing_takes_the_commits_off() {
    let fixture = fixture();
    moved_on(&fixture);
    create(&fixture, "other", "main");
    commit_at(&fixture, "o1", 6);
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "--onto", "other", "parent"]);

    assert_base(&fixture, "child", "parent", "child~3", &CREATED);
}

#[test]
fn a_parent_that_was_moved_by_force_is_no_rewritten_parent() {
    let moves: [&[&str]; 4] = [
        &["branch", "-q", "-f", "parent", "main"],
        &["switch", "-q", "-C", "parent", "main"],
        &["checkout", "-q", "-B", "parent", "main"],
        &["update-ref", "-m", "moved", "refs/heads/parent", "main"],
    ];
    for command in moves {
        let fixture = fixture();
        moved_on(&fixture);
        switch(&fixture, "main");
        fixture.git(command);

        assert_base(&fixture, "child", "parent", "child~3", &CREATED);
    }
}

#[test]
fn a_copy_of_the_ref_itself_is_no_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    fixture.git(&["branch", "-c", "child", "backup"]);
    switch(&fixture, "child");
    commit_at(&fixture, "c2", 7);

    assert_base(&fixture, "child", "parent", "child~2", &CREATED);
}

#[test]
fn a_branch_made_in_a_linked_worktree_is_known_by_the_reflog_of_that_worktree() {
    let fixture = fixture();
    moved_on(&fixture);
    let tree = fixture.dir.path().join("tree");
    let path = tree.display().to_string();
    fixture.git(&["worktree", "add", "-q", "--detach", &path, "parent"]);
    switch(&fixture, "main");
    fixture.git_in(&tree, &["switch", "-q", "parent"]);
    // `Created from HEAD`: what `HEAD` was says the reflog of this worktree alone.
    fixture.git_in(&tree, &["switch", "-q", "-c", "in-tree"]);
    fixture.git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "i1"]);
    fixture.git_in(&tree, &["switch", "-q", "parent"]);
    fixture.git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "p3"]);

    assert_base(&fixture, "in-tree", "parent", "in-tree~1", &CREATED);
}

#[test]
fn odd_branch_names_are_read_from_the_reflogs() {
    let fixture = fixture();
    let parent = "feature/@v2-\u{fc}ber";
    let child = "t\u{e9}ma/child@1";
    create(&fixture, parent, "main");
    commit_at(&fixture, "p1", 1);
    create(&fixture, child, "HEAD");
    commit_at(&fixture, "c1", 2);
    switch(&fixture, parent);
    commit_at(&fixture, "p2", 3);

    assert_base(&fixture, child, parent, &format!("{parent}~1"), &CREATED);
}

/// Without a reflog that says where the branches came from, two that both moved on cannot be
/// told apart.
#[track_caller]
fn assert_cannot_tell(fixture: &Fixture) {
    assert_ambiguous(fixture, "child", &["parent", "origin/main"]);
}

#[test]
fn an_expired_reflog_says_nothing() {
    let fixture = fixture();
    moved_on(&fixture);
    commit_at(&fixture, "p3", 8);
    assert_base(&fixture, "child", "parent", "child~1", &CREATED);

    fixture.git(&["reflog", "expire", "--expire=now", "--all"]);
    assert_cannot_tell(&fixture);
}

#[test]
fn a_repository_that_keeps_no_reflog_says_nothing() {
    let fixture = fixture();
    fixture.git(&["config", "core.logAllRefUpdates", "false"]);
    moved_on(&fixture);
    commit_at(&fixture, "p3", 8);

    assert_cannot_tell(&fixture);
}

#[test]
fn a_child_without_its_reflog_has_a_contained_parent() {
    let fixture = fixture();
    moved_on(&fixture);
    std::fs::remove_file(fixture.work.join(".git/logs/refs/heads/child")).expect("log");

    let contained = Reason::Contained;
    assert_base(&fixture, "child", "parent", "parent", &contained);
}

#[test]
fn a_rebase_that_dropped_landed_commits_replaced_them() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "child", "main");
    fixture.commit("c1");
    fixture.git(&["merge", "-q", "--no-edit", "--no-ff", "parent"]);
    switch(&fixture, "main");
    fixture.git(&["merge", "-q", "--squash", "parent"]);
    fixture.git(&["commit", "-q", "-m", "squashed"]);
    fixture.git(&["push", "-q", "origin", "main"]);
    // Nothing is left to carry over: the parent is at the target.
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "origin/main"]);
    assert_eq!(rev(&fixture, "parent"), rev(&fixture, "origin/main"));

    // Its work is in `main`, which takes its place.
    assert_eq!(base_of(&fixture, "child").name, "origin/main");

    // With new work it is a base again, with what was merged from it.
    switch(&fixture, "parent");
    fixture.commit("p2");
    let graph = assert_bases(&fixture, "child", &["origin/main", "parent"], &["parent"]);
    assert!(!graph.must_skip(), "{graph:#?}");
}
