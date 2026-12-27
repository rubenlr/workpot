//! The base and the fork commit of a branch, on real repositories. Every case names the branch
//! that a rebase would go onto and the commit after which it would start to replay.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture, isolate};
use std::process::Command;
use workpot_git::base::{Answer, Base, Finder, Found, Kinship, Reason, Setting, TieBreak};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;

fn find_with(fixture: &Fixture, revision: &str, explicit: Option<&str>) -> Found {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");
    let found = finder.find(revision, explicit).expect("find");
    assert!(found.unjudged.is_empty(), "{:?}", found.unjudged);
    found
}

fn find(fixture: &Fixture, revision: &str) -> Found {
    find_with(fixture, revision, None)
}

fn base_of(fixture: &Fixture, revision: &str) -> Base {
    match find(fixture, revision).answer {
        Answer::Base(base) => base,
        other => panic!("{revision}: {other:?}"),
    }
}

/// The base, the fork commit as a revision, and the reason.
#[track_caller]
fn assert_base(fixture: &Fixture, revision: &str, name: &str, fork: &str, reason: &Reason) {
    let base = base_of(fixture, revision);
    assert_eq!(
        (base.name.as_str(), base.fork.to_string(), &base.reason),
        (name, rev(fixture, fork), reason),
        "base of {revision}"
    );
}

fn candidates(fixture: &Fixture, revision: &str) -> Vec<String> {
    match find(fixture, revision).answer {
        Answer::Ambiguous(candidates) => candidates.into_iter().map(|c| c.name).collect(),
        other => panic!("{revision}: {other:?}"),
    }
}

fn rev(fixture: &Fixture, revision: &str) -> String {
    fixture.git(&["rev-parse", &format!("{revision}^{{commit}}")])
}

fn switch(fixture: &Fixture, name: &str) {
    fixture.git(&["switch", "-q", name]);
}

fn create(fixture: &Fixture, name: &str, from: &str) {
    fixture.git(&["switch", "-q", "-c", name, from]);
}

/// As a clone has it: nothing says where a branch came from.
fn forget_reflogs(fixture: &Fixture) {
    std::fs::remove_dir_all(fixture.work.join(".git/logs")).expect("logs");
}

/// A commit on `main`, pushed.
fn advance_main(fixture: &Fixture, file: &str) {
    switch(fixture, "main");
    fixture.commit(file);
    fixture.git(&["push", "-q", "origin", "main"]);
}

/// `parent` with `p1` and `p2`, and `child` from `parent` with `c1`.
fn stack(fixture: &Fixture) {
    create(fixture, "parent", "main");
    fixture.commit("p1");
    fixture.commit("p2");
    create(fixture, "child", "HEAD");
    fixture.commit("c1");
}

const CREATED: Reason = Reason::Parent(Kinship::CreatedFrom);
const CONTAINED: Reason = Reason::Parent(Kinship::Contained);

#[test]
fn parent_and_child_that_both_moved_on_need_the_reflog() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);

    forget_reflogs(&fixture);
    assert_eq!(candidates(&fixture, "child"), ["parent", "origin/main"]);
}

#[test]
fn a_parent_that_did_not_move_needs_no_reflog() {
    let fixture = fixture();
    stack(&fixture);
    forget_reflogs(&fixture);

    assert_base(&fixture, "child", "parent", "parent", &CONTAINED);
}

#[test]
fn a_stack_of_three_gives_the_nearest_parent() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "HEAD");
    fixture.commit("t1");

    assert_base(&fixture, "top", "child", "child", &CREATED);
    assert_base(&fixture, "child", "parent", "parent", &CREATED);
    assert_base(&fixture, "parent", "origin/main", "main", &Reason::Target);
}

#[test]
fn a_leftover_sibling_from_the_same_commit_is_no_parent() {
    let fixture = fixture();
    fixture.branch_with_commit("leftover");
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);
    forget_reflogs(&fixture);
    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);
}

#[test]
fn a_child_that_merged_main_after_its_parent_did_keeps_the_fork_on_the_parent() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "child", "HEAD");
    fixture.commit("c1");
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["merge", "-q", "--no-edit", "main"]);
    advance_main(&fixture, "m2");
    switch(&fixture, "child");
    fixture.git(&["merge", "-q", "--no-edit", "main"]);

    assert_base(&fixture, "child", "parent", "child~1~1", &CREATED);
}

#[test]
fn a_sibling_that_was_merged_into_the_branch_is_no_parent() {
    let fixture = fixture();
    create(&fixture, "sibling", "main");
    fixture.commit("s1");
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    fixture.git(&["merge", "-q", "--no-edit", "sibling"]);

    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);
}

#[test]
fn other_children_and_a_backup_copy_leave_the_answer_clear() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "other", "parent");
    fixture.commit("o1");
    switch(&fixture, "child");
    fixture.git(&["branch", "backup"]);
    fixture.commit("c2");
    switch(&fixture, "parent");
    fixture.commit("p3");

    assert_base(&fixture, "child", "parent", "parent~1", &CREATED);
}

#[test]
fn a_backup_made_with_switch_is_known_from_the_reflog_of_head() {
    let fixture = fixture();
    create(&fixture, "a-to-b", "main");
    fixture.commit("f1");
    create(&fixture, "to", "HEAD");
    switch(&fixture, "a-to-b");
    fixture.commit("f2");

    assert_base(&fixture, "a-to-b", "origin/main", "main", &Reason::Target);
}

#[test]
fn a_release_cut_after_the_branch_is_not_its_base() {
    let fixture = fixture();
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    advance_main(&fixture, "m1");
    create(&fixture, "release/1", "main");
    fixture.commit("r1");
    fixture.git(&["push", "-q", "origin", "release/1"]);

    let tie = Reason::Tie(TieBreak::CreatedFrom);
    assert_base(&fixture, "feat", "origin/main", "feat~1", &tie);
}

#[test]
fn a_release_cut_before_the_branch_is_its_base() {
    let fixture = fixture();
    create(&fixture, "release/1", "main");
    fixture.commit("r1");
    fixture.git(&["push", "-q", "origin", "release/1"]);
    create(&fixture, "fix", "HEAD");
    fixture.commit("f1");
    advance_main(&fixture, "m1");

    assert_base(
        &fixture,
        "fix",
        "origin/release/1",
        "release/1",
        &Reason::Target,
    );
}

#[test]
fn a_release_without_commits_of_its_own_wins_the_tie_by_the_reflog() {
    let fixture = fixture();
    fixture.git(&["push", "-q", "origin", "main:release/1"]);
    advance_main(&fixture, "m1");
    create(&fixture, "fix", "origin/release/1");
    fixture.commit("f1");

    let created = Reason::Tie(TieBreak::CreatedFrom);
    assert_base(&fixture, "fix", "origin/release/1", "fix~1", &created);

    forget_reflogs(&fixture);
    let default = Reason::Tie(TieBreak::DefaultBranch);
    assert_base(&fixture, "fix", "origin/main", "fix~1", &default);
}

#[test]
fn a_finished_parent_hands_on_its_base_and_keeps_the_fork() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.git(&["merge", "-q", "--squash", "parent"]);
    fixture.git(&["commit", "-q", "-m", "squashed"]);
    fixture.git(&["push", "-q", "origin", "main"]);

    let base = base_of(&fixture, "child");
    assert_eq!(base.name, "origin/main");
    assert_eq!(base.fork.to_string(), rev(&fixture, "parent"));
    assert_eq!(base.finished, ["parent"]);
}

#[test]
fn a_finished_parent_is_one_without_the_reflog_too() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    switch(&fixture, "main");
    fixture.git(&["merge", "-q", "--squash", "parent"]);
    fixture.git(&["commit", "-q", "-m", "squashed"]);
    fixture.git(&["push", "-q", "origin", "main"]);
    forget_reflogs(&fixture);

    let base = base_of(&fixture, "child");
    assert_eq!(base.name, "origin/main");
    assert_eq!(base.fork.to_string(), rev(&fixture, "child~1"));
    assert_eq!(base.finished, ["parent"]);
}

#[test]
fn an_amended_parent_counts_with_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.git(&["commit", "-q", "--amend", "-m", "p2 again"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
}

#[test]
fn a_rebased_parent_counts_with_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "main"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
}

#[test]
fn a_parent_moved_by_update_refs_counts_with_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "other", "child~1");
    fixture.commit("o1");
    advance_main(&fixture, "m1");
    switch(&fixture, "other");
    fixture.git(&["rebase", "-q", "--update-refs", "main"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
}

#[test]
fn a_parent_that_was_reset_is_no_rewritten_parent() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.git(&["reset", "-q", "--hard", "main"]);

    assert_base(&fixture, "child", "origin/main", "main", &Reason::Target);
}

#[test]
fn commits_that_were_moved_off_a_parent_stay_with_the_child() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.git(&["push", "-q", "origin", "parent"]);
    // `p2` goes to the child alone; the pushed parent still has it.
    fixture.git(&["reset", "-q", "--hard", "HEAD~1"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);
}

#[test]
fn commits_moved_from_a_local_main_stay_with_the_new_branch() {
    let fixture = fixture();
    fixture.commit("w1");
    fixture.commit("w2");
    fixture.git(&["branch", "moved"]);
    fixture.git(&["reset", "-q", "--hard", "origin/main"]);

    assert_base(
        &fixture,
        "moved",
        "origin/main",
        "origin/main",
        &Reason::Target,
    );
}

#[test]
fn a_rebase_that_replays_nothing_replaces_no_commit() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "--onto", "main", "parent"]);

    assert_base(&fixture, "child", "origin/main", "child~3", &Reason::Target);
}

#[test]
fn an_aborted_rebase_changes_nothing() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    std::fs::write(fixture.work.join("p1"), "other").expect("write");
    fixture.git(&["add", "p1"]);
    fixture.git(&["commit", "-q", "-m", "clash"]);
    switch(&fixture, "parent");
    let mut rebase = Command::new("git");
    isolate(&mut rebase, fixture.dir.path());
    let output = rebase
        .arg("-C")
        .arg(&fixture.work)
        .args(["rebase", "main"])
        .output()
        .expect("git");
    assert!(!output.status.success(), "a conflict was expected");
    fixture.git(&["rebase", "--abort"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);
}

#[test]
fn a_renamed_parent_and_a_linked_worktree_keep_their_reflogs() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    let tree = fixture.dir.path().join("tree");
    let tree = tree.display().to_string();
    fixture.git(&["worktree", "add", "-q", &tree, "parent"]);
    let tree = fixture.dir.path().join("tree");
    fixture.git_in(&tree, &["branch", "-q", "-m", "renamed"]);
    fixture.git_in(&tree, &["commit", "-q", "--amend", "-m", "p2 again"]);
    fixture.git_in(&tree, &["switch", "-q", "-c", "in-tree"]);
    fixture.git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "i1"]);

    assert_base(&fixture, "child", "renamed", "child~1", &CONTAINED);
    assert_base(&fixture, "in-tree", "renamed", "renamed", &CREATED);
}

#[test]
fn a_protected_branch_has_no_base() {
    let fixture = fixture();
    fixture.commit("on-main");

    for revision in ["main", "HEAD", "origin/main", "origin/HEAD"] {
        let found = find(&fixture, revision);
        assert!(matches!(found.answer, Answer::Protected), "{revision}");
    }
}

#[test]
fn a_new_branch_and_a_commit_are_based_on_the_target() {
    let fixture = fixture();
    create(&fixture, "new", "main");
    switch(&fixture, "main");
    advance_main(&fixture, "m1");

    assert_base(&fixture, "new", "origin/main", "new", &Reason::Target);
    stack(&fixture);
    // A commit of the child is on top of the parent, at the tip of the child and below it.
    let commit = rev(&fixture, "child");
    assert_base(&fixture, &commit, "parent", "parent", &CONTAINED);
    fixture.commit("c2");
    assert_base(&fixture, "child~1", "parent", "parent", &CONTAINED);
}

#[test]
fn an_upstream_of_another_name_is_no_part_of_the_branch() {
    let fixture = fixture();
    create(&fixture, "feat", "origin/main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);
}

#[test]
fn a_pushed_copy_is_the_branch_itself() {
    let fixture = fixture();
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    fixture.git(&["push", "-q", "origin", "feat"]);
    fixture.commit("f2");

    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);
    assert_base(
        &fixture,
        "origin/feat",
        "origin/main",
        "main",
        &Reason::Target,
    );
}

/// `upstream` as a second remote of the same repository.
fn add_upstream(fixture: &Fixture) {
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "--bare", "remote.git", "up.git"]);
    fixture.git(&["remote", "add", "upstream", "../up.git"]);
    fixture.git(&["fetch", "-q", "upstream"]);
}

#[test]
fn a_fork_keeps_upstream_as_the_base_after_a_push_to_origin() {
    let fixture = fixture();
    add_upstream(&fixture);
    create(&fixture, "feat", "upstream/main");
    fixture.commit("f1");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);

    assert_base(&fixture, "feat", "upstream/main", "main", &Reason::Target);
}

#[test]
fn of_two_remotes_the_one_that_contains_the_other_is_the_base() {
    let fixture = fixture();
    add_upstream(&fixture);
    advance_main(&fixture, "m1");
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "origin/main", "main", &Reason::Target);

    // They have diverged: `upstream` comes first.
    create(&fixture, "other", "upstream/main");
    fixture.commit("u1");
    fixture.git(&["push", "-q", "upstream", "other:main"]);
    switch(&fixture, "main");
    fixture.git(&["branch", "-q", "-D", "other"]);
    assert_base(&fixture, "feat", "upstream/main", "main~1", &Reason::Target);
}

#[test]
fn an_explicit_base_wins_and_the_config_wins_over_the_caller() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["branch", "develop", "main"]);
    let explicit = |answer: Answer| match answer {
        Answer::Base(base) => (base.name, base.reason),
        other => panic!("{other:?}"),
    };

    let found = find_with(&fixture, "child", Some("develop"));
    let caller = Reason::Explicit(Setting::Caller);
    assert_eq!(explicit(found.answer), ("develop".to_string(), caller));

    fixture.git(&["config", "branch.child.base", "main"]);
    let found = find_with(&fixture, "child", Some("develop"));
    let config = Reason::Explicit(Setting::Config);
    assert_eq!(found.branch.as_deref(), Some("child"));
    assert_eq!(
        explicit(found.answer),
        ("origin/main".to_string(), config.clone())
    );
    // A full ref name stands for itself.
    fixture.git(&["config", "branch.child.base", "refs/heads/main"]);
    assert_base(&fixture, "child", "main", "main", &config);
}

#[test]
fn an_explicit_base_that_is_gone_or_the_branch_itself_is_said() {
    let fixture = fixture();
    stack(&fixture);

    fixture.git(&["config", "branch.child.base", "nowhere"]);
    let answer = find(&fixture, "child").answer;
    assert!(
        matches!(&answer, Answer::ExplicitGone { name, .. } if name == "nowhere"),
        "{answer:?}"
    );
    for itself in ["child", "refs/heads/child"] {
        fixture.git(&["config", "branch.child.base", itself]);
        let answer = find(&fixture, "child").answer;
        assert!(
            matches!(answer, Answer::ExplicitItself { .. }),
            "{answer:?}"
        );
    }
}

#[test]
fn an_explicit_base_that_is_finished_hands_on_its_base() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.land("parent");
    fixture.git(&["config", "branch.child.base", "parent"]);

    let base = base_of(&fixture, "child");
    assert_eq!(base.name, "origin/main");
    assert_eq!(base.fork.to_string(), rev(&fixture, "parent"));
    assert_eq!(base.finished, ["parent"]);
}

#[test]
fn finished_branches_that_name_each_other_are_a_cycle() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.land("child");
    fixture.git(&["config", "branch.child.base", "parent"]);
    fixture.git(&["config", "branch.parent.base", "child"]);

    let answer = find(&fixture, "child").answer;
    assert!(matches!(answer, Answer::Cycle(_)), "{answer:?}");
}

#[test]
fn a_branch_without_common_history_has_no_base() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "--orphan", "alone"]);
    fixture.commit("a1");

    let answer = find(&fixture, "alone").answer;
    assert!(matches!(answer, Answer::NoCommonHistory), "{answer:?}");
}

#[test]
fn a_sibling_merged_into_a_stacked_branch_does_not_replace_the_parent() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "sibling", "parent");
    fixture.commit("s1");
    switch(&fixture, "child");
    fixture.git(&["merge", "-q", "--no-edit", "sibling"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);

    // Without the reflog, it looks like a parent that moved on and was merged.
    forget_reflogs(&fixture);
    assert_eq!(candidates(&fixture, "child"), ["sibling", "parent"]);
}

#[test]
fn a_parent_that_moved_on_and_was_merged_is_still_the_parent() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    switch(&fixture, "child");
    fixture.git(&["merge", "-q", "--no-edit", "parent"]);
    forget_reflogs(&fixture);

    assert_base(&fixture, "child", "parent", "parent", &CONTAINED);
}

#[test]
fn a_finished_parent_whose_config_names_the_child_is_a_cycle() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.land("parent");
    fixture.git(&["config", "branch.child.base", "parent"]);
    fixture.git(&["config", "branch.parent.base", "child"]);

    let answer = find(&fixture, "child").answer;
    assert!(matches!(answer, Answer::Cycle(_)), "{answer:?}");
}

#[test]
fn an_earlier_tip_of_an_explicit_base_does_not_swallow_the_branch() {
    let fixture = fixture();
    create(&fixture, "develop", "main");
    fixture.commit("d1");
    create(&fixture, "feat", "HEAD");
    fixture.commit("f1");
    switch(&fixture, "develop");
    // `develop` took the work of `feat` in, and then threw it out again.
    fixture.git(&["merge", "-q", "--ff-only", "feat"]);
    fixture.git(&["commit", "-q", "--amend", "-m", "f1 again"]);
    fixture.git(&["config", "branch.feat.base", "develop"]);

    let config = Reason::Explicit(Setting::Config);
    assert_base(&fixture, "feat", "develop", "feat~1", &config);
}

#[test]
fn a_detached_head_is_a_commit() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["switch", "-q", "--detach", "parent~1"]);

    let found = find(&fixture, "HEAD");
    assert_eq!(found.branch, None);
    assert_base(&fixture, "HEAD", "origin/main", "main", &Reason::Target);
}
