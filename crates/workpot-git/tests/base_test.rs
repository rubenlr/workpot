//! The base and the fork commit of a branch, on real repositories. Every case names the branch
//! that a rebase would go onto and the commit after which it would start to replay.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture};
use workpot_git::Error;
use workpot_git::base::{Answer, Doubt, Finder, Note, Reason, Setting};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;

#[test]
fn parent_and_child_that_both_moved_on_need_the_reflog() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);

    assert_replays(&fixture, "child", &["c1"]);

    forget_reflogs(&fixture);
    let graph = graph(&fixture, "child");
    assert!(graph.bases.is_empty(), "{graph:#?}");
    assert_eq!(graph.ambiguous[0].doubt, Doubt::Source);
    let found: Vec<_> = graph.ambiguous[0]
        .candidates
        .iter()
        .map(|c| (c.name.as_str(), c.fork.map(|fork| fork.to_string())))
        .collect();
    // Each candidate comes with the fork commit that it would give.
    assert_eq!(
        found,
        [
            ("parent", Some(rev(&fixture, "child~1"))),
            ("origin/main", Some(rev(&fixture, "main"))),
        ]
    );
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
    assert_replays(&fixture, "top", &["t1"]);
    assert_base(&fixture, "child", "parent", "parent", &CREATED);
    assert_base(&fixture, "parent", "origin/main", "main", &CREATED);
}

#[test]
fn a_leftover_sibling_from_the_same_commit_is_no_parent() {
    let fixture = fixture();
    fixture.branch_with_commit("leftover");
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "origin/main", "main", &CREATED);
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

    // `main` is a base too, below the parent.
    let graph = assert_bases(&fixture, "child", &["origin/main", "parent"], &["parent"]);
    let parent = named(&graph, "parent");
    assert_eq!(
        (parent.fork.to_string(), &parent.reason),
        (rev(&fixture, "child~1~1"), &CREATED)
    );
    assert_eq!(parent.below, ["origin/main"]);
}

#[test]
fn a_sibling_that_was_merged_into_the_branch_is_joined_and_not_the_source() {
    let fixture = fixture();
    create(&fixture, "sibling", "main");
    fixture.commit("s1");
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    fixture.git(&["merge", "-q", "--no-edit", "sibling"]);

    let graph = assert_bases(&fixture, "feat", &["origin/main", "sibling"], &["sibling"]);
    assert_eq!(named(&graph, "origin/main").reason, CREATED);
    let sibling = named(&graph, "sibling");
    let merge = fixture.git(&["rev-parse", "feat"]);
    assert_eq!(
        sibling.reason.clone(),
        Reason::Joined(merge.parse().expect("oid"))
    );
    assert_eq!(sibling.fork.to_string(), rev(&fixture, "sibling"));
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

    assert_base(&fixture, "a-to-b", "origin/main", "main", &CREATED);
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

    assert_base(&fixture, "feat", "origin/main", "feat~1", &CREATED);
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

    assert_base(&fixture, "fix", "origin/release/1", "release/1", &CREATED);
}

#[test]
fn a_release_without_commits_of_its_own_wins_the_tie_by_the_reflog() {
    let fixture = fixture();
    fixture.git(&["push", "-q", "origin", "main:release/1"]);
    advance_main(&fixture, "m1");
    create(&fixture, "fix", "origin/release/1");
    fixture.commit("f1");

    assert_base(&fixture, "fix", "origin/release/1", "fix~1", &CREATED);

    forget_reflogs(&fixture);
    let default = Reason::Tie;
    assert_base(&fixture, "fix", "origin/main", "fix~1", &default);
}

#[test]
fn a_finished_parent_hands_on_its_base_and_keeps_the_fork() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    squash(&fixture, "parent");
    fixture.git(&["push", "-q", "origin", "main"]);

    let target = CREATED;
    assert_past(
        &fixture,
        "child",
        &["parent"],
        "origin/main",
        "parent",
        &target,
    );
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn a_finished_parent_is_one_without_the_reflog_too() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    switch(&fixture, "main");
    squash(&fixture, "parent");
    fixture.git(&["push", "-q", "origin", "main"]);
    forget_reflogs(&fixture);

    let target = Reason::Target;
    assert_past(
        &fixture,
        "child",
        &["parent"],
        "origin/main",
        "child~1",
        &target,
    );
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn an_amended_parent_counts_with_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.git(&["commit", "-q", "--amend", "-m", "p2 again"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn a_rebased_parent_counts_with_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "main"]);

    assert_base(&fixture, "child", "parent", "child~1", &CREATED);
    assert_replays(&fixture, "child", &["c1"]);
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
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn a_parent_that_was_reset_stays_the_base_and_is_no_rewritten_parent() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.git(&["reset", "-q", "--hard", "main"]);

    assert_base(&fixture, "child", "parent", "main", &CREATED);
    assert_replays(&fixture, "child", &["p1", "p2", "c1"]);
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
    assert_replays(&fixture, "child", &["p2", "c1"]);
}

#[test]
fn commits_moved_from_a_local_main_stay_with_the_new_branch() {
    let fixture = fixture();
    fixture.commit("w1");
    fixture.commit("w2");
    fixture.git(&["branch", "moved"]);
    fixture.git(&["reset", "-q", "--hard", "origin/main"]);

    assert_base(&fixture, "moved", "origin/main", "origin/main", &CREATED);
}

#[test]
fn a_rebase_that_replays_nothing_replaces_no_commit() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "--onto", "main", "parent"]);

    assert_base(&fixture, "child", "origin/main", "child~3", &CREATED);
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
    let rebased = try_git(&fixture, &["rebase", "main"]);
    assert!(!rebased, "a conflict was expected");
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

    assert_base(&fixture, "child", "renamed", "child~1", &CREATED);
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

    assert_base(&fixture, "new", "origin/main", "new", &CREATED);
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

    assert_base(&fixture, "feat", "origin/main", "main", &CREATED);
}

#[test]
fn a_pushed_copy_is_the_branch_itself() {
    let fixture = fixture();
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    fixture.git(&["push", "-q", "origin", "feat"]);
    fixture.commit("f2");

    assert_base(&fixture, "feat", "origin/main", "main", &CREATED);
    assert_base(
        &fixture,
        "origin/feat",
        "origin/main",
        "main",
        &Reason::Target,
    );
}

#[test]
fn a_fork_keeps_upstream_as_the_base_after_a_push_to_origin() {
    let fixture = fixture();
    add_upstream(&fixture);
    create(&fixture, "feat", "upstream/main");
    fixture.commit("f1");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);

    assert_base(&fixture, "feat", "upstream/main", "main", &CREATED);
}

#[test]
fn of_two_remotes_the_one_that_contains_the_other_is_the_base() {
    let fixture = fixture();
    add_upstream(&fixture);
    advance_main(&fixture, "m1");
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "origin/main", "main", &CREATED);

    // They have diverged: `upstream` comes first.
    create(&fixture, "other", "upstream/main");
    fixture.commit("u1");
    fixture.git(&["push", "-q", "upstream", "other:main"]);
    switch(&fixture, "main");
    fixture.git(&["branch", "-q", "-D", "other"]);
    assert_base(&fixture, "feat", "upstream/main", "main~1", &CREATED);
}

#[test]
fn an_explicit_base_wins_and_the_config_wins_over_the_caller() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["branch", "develop", "main"]);
    let explicit = |answer: Answer| match answer {
        Answer::Bases(graph) => {
            let base = only_base(graph);
            (base.name, base.reason)
        }
        other => panic!("{other:?}"),
    };

    let found = find_with(&fixture, "child", &["develop"]);
    let caller = Reason::Explicit(Setting::Caller);
    assert_eq!(explicit(found.answer), ("develop".to_string(), caller));

    fixture.git(&["config", "branch.child.base", "main"]);
    let found = find_with(&fixture, "child", &["develop"]);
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
    let answer = graph(&fixture, "child");
    assert!(answer.bases.is_empty() && answer.must_skip());
    assert!(
        matches!(&answer.notes[..], [Note::ExplicitGone { name, .. }] if name == "nowhere"),
        "{answer:?}"
    );
    for itself in ["child", "refs/heads/child"] {
        fixture.git(&["config", "branch.child.base", itself]);
        let answer = graph(&fixture, "child");
        assert!(answer.bases.is_empty() && answer.must_skip());
        assert!(
            matches!(&answer.notes[..], [Note::ExplicitItself { .. }]),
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

    let target = CREATED;
    assert_past(
        &fixture,
        "child",
        &["parent"],
        "origin/main",
        "parent",
        &target,
    );
}

#[test]
fn finished_branches_that_name_each_other_are_a_cycle() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.land("child");
    fixture.git(&["config", "branch.child.base", "parent"]);
    fixture.git(&["config", "branch.parent.base", "child"]);

    let answer = graph(&fixture, "child");
    assert!(answer.bases.is_empty() && answer.must_skip());
    assert!(matches!(&answer.notes[..], [Note::Cycle(_)]), "{answer:?}");
}

#[test]
fn a_branch_without_common_history_has_no_base() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "--orphan", "alone"]);
    fixture.commit("a1");

    let answer = graph(&fixture, "alone");
    assert!(answer.bases.is_empty() && answer.ambiguous.is_empty());
    assert_eq!(answer.notes, [Note::NoCommonHistory { name: None }]);
}

#[test]
fn a_sibling_merged_into_a_stacked_branch_is_the_top_base_above_the_parent() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "sibling", "parent");
    fixture.commit("s1");
    switch(&fixture, "child");
    fixture.git(&["merge", "-q", "--no-edit", "sibling"]);

    let graph = assert_bases(&fixture, "child", &["parent", "sibling"], &["sibling"]);
    assert_eq!(named(&graph, "parent").reason, CREATED);

    // Without the reflog, the merge still says which one was merged.
    forget_reflogs(&fixture);
    let graph = assert_bases(&fixture, "child", &["parent", "sibling"], &["sibling"]);
    assert_eq!(named(&graph, "parent").reason, CONTAINED);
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

    // It is joined, above the target that the child was left with.
    let graph = assert_bases(&fixture, "child", &["origin/main", "parent"], &["parent"]);
    assert_eq!(
        named(&graph, "parent").fork.to_string(),
        rev(&fixture, "parent")
    );
}

#[test]
fn a_finished_parent_whose_config_names_the_child_is_a_cycle() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.land("parent");
    fixture.git(&["config", "branch.child.base", "parent"]);
    fixture.git(&["config", "branch.parent.base", "child"]);

    let answer = graph(&fixture, "child");
    assert!(answer.bases.is_empty() && answer.must_skip());
    assert!(matches!(&answer.notes[..], [Note::Cycle(_)]), "{answer:?}");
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

#[test]
fn a_commit_on_main_is_based_on_the_target() {
    let fixture = fixture();
    advance_main(&fixture, "m1");
    fixture.commit("local");

    let pushed = rev(&fixture, "main~1");
    assert_base(&fixture, &pushed, "origin/main", "main~1", &Reason::Target);
    let seed = rev(&fixture, "main~2");
    assert_base(&fixture, &seed, "origin/main", "main~2", &Reason::Target);
    let unpushed = rev(&fixture, "main");
    assert_base(
        &fixture,
        &unpushed,
        "origin/main",
        "main~1",
        &Reason::Target,
    );
}

/// The branch that it was created from stays the base of a branch without commits of its own.
#[test]
fn a_new_child_without_commits_whose_parent_moved_on_has_the_parent() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "child", "HEAD");
    switch(&fixture, "parent");
    fixture.commit("p2");

    assert_base(&fixture, "child", "parent", "child", &CREATED);
}

#[test]
fn a_parent_is_known_by_the_reflog_when_it_is_not_on_the_first_parent_chain() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    create(&fixture, "child", "parent");
    fixture.commit("c1");
    switch(&fixture, "parent");
    fixture.commit("p1");
    switch(&fixture, "child");
    fixture.git(&["merge", "-q", "--no-edit", "parent"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);
}

#[test]
fn two_parents_at_the_same_distance_are_told_apart_by_the_reflog_only() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["branch", "-c", "parent", "copy"]);

    assert_base(&fixture, "child", "parent", "parent", &CREATED);
    // The copy was made from the parent, so the parent is not based on it.
    assert_base(&fixture, "copy", "origin/main", "main", &CREATED);

    forget_reflogs(&fixture);
    assert_ambiguous(&fixture, "child", &["copy", "parent"]);
}

#[test]
fn a_nearer_branch_of_unknown_relation_makes_the_answer_ambiguous() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "HEAD");
    fixture.commit("t1");
    switch(&fixture, "child");
    fixture.commit("c2");
    forget_reflogs(&fixture);

    // `parent` is contained; `child` moved on and is nearer.
    assert_ambiguous(&fixture, "top", &["child", "parent"]);
}

#[test]
fn a_finished_ref_has_no_parent_for_being_finished() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    switch(&fixture, "main");
    for branch in ["parent", "child"] {
        squash(&fixture, branch);
    }
    fixture.git(&["push", "-q", "origin", "main"]);
    forget_reflogs(&fixture);

    assert_ambiguous(&fixture, "child", &["parent", "origin/main"]);
}

#[test]
fn finished_parents_that_lead_back_are_a_cycle() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "HEAD");
    fixture.commit("t1");
    switch(&fixture, "main");
    fixture.land("top");
    fixture.git(&["config", "branch.top.base", "child"]);
    fixture.git(&["config", "branch.child.base", "parent"]);
    fixture.git(&["config", "branch.parent.base", "child"]);

    let answer = graph(&fixture, "top");
    assert!(answer.bases.is_empty() && answer.must_skip());
    assert!(
        matches!(&answer.notes[..], [Note::Cycle(names)] if names == &["top", "child", "parent", "child"]),
        "{answer:?}"
    );
}

#[test]
fn only_some_tips_of_a_branch_containing_the_ref_need_the_reflog() {
    let fixture = fixture();
    stack(&fixture);
    // The child was merged into the parent on the host, not in the local branch.
    fixture.git(&["push", "-q", "origin", "child:parent"]);

    // The source is known, and the work of the child stays its own.
    assert_base(&fixture, "child", "parent", "parent", &CREATED);
    assert_replays(&fixture, "child", &["c1"]);

    forget_reflogs(&fixture);
    assert_ambiguous(&fixture, "child", &["parent", "origin/main"]);
}

/// Two more remotes, `one` and `two`, and `origin` under the name `gone`, so that no remote is a
/// preferred one.
fn without_preferred_remotes(fixture: &Fixture) {
    let root = fixture.dir.path();
    fixture.git(&["remote", "rename", "origin", "gone"]);
    for name in ["one", "two"] {
        let bare = format!("{name}.git");
        fixture.git_in(root, &["clone", "-q", "--bare", "remote.git", &bare]);
        fixture.git(&["remote", "add", name, &format!("../{bare}")]);
        fixture.git(&["fetch", "-q", name]);
    }
    fixture.git(&["remote", "remove", "gone"]);
}

/// Push a commit of its own on `main` to `remote`.
fn diverge(fixture: &Fixture, remote: &str) {
    create(fixture, "side", "main");
    fixture.commit(&format!("on-{remote}"));
    fixture.git(&["push", "-q", remote, "side:main"]);
    switch(fixture, "main");
    fixture.git(&["branch", "-q", "-D", "side"]);
}

#[test]
fn diverged_remotes_without_a_preferred_one_are_ambiguous() {
    let fixture = fixture();
    without_preferred_remotes(&fixture);
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    diverge(&fixture, "one");
    diverge(&fixture, "two");

    assert_ambiguous(&fixture, "feat", &["one/main", "two/main"]);
    fixture.git(&["config", "branch.feat.base", "main"]);
    assert_ambiguous(&fixture, "feat", &["one/main", "two/main"]);
}

#[test]
fn the_remote_of_the_own_upstream_decides_between_diverged_remotes() {
    let fixture = fixture();
    without_preferred_remotes(&fixture);
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    fixture.git(&["push", "-q", "-u", "two", "feat"]);
    diverge(&fixture, "one");
    diverge(&fixture, "two");

    assert_base(&fixture, "feat", "two/main", "main", &CREATED);
}

#[test]
fn a_parent_that_is_only_on_a_remote_is_one() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["push", "-q", "origin", "parent"]);
    fixture.git(&["branch", "-q", "-D", "parent"]);

    assert_base(&fixture, "child", "origin/parent", "child~1", &CREATED);
    assert_replays(&fixture, "child", &["c1"]);
    forget_reflogs(&fixture);
    assert_base(&fixture, "child", "origin/parent", "child~1", &CONTAINED);
}

/// `parent` only on `one` and `two`, where the two have diverged; `child` is on top of that of
/// `one`.
fn diverged_parent_on_remotes(fixture: &Fixture) {
    without_preferred_remotes(fixture);
    stack(fixture);
    fixture.git(&["push", "-q", "one", "parent"]);
    create(fixture, "other", "main");
    fixture.commit("q1");
    fixture.git(&["push", "-q", "two", "other:parent"]);
    switch(fixture, "child");
    fixture.git(&["branch", "-q", "-D", "parent", "other"]);
}

#[test]
fn a_diverged_parent_on_remotes_is_ambiguous() {
    let fixture = fixture();
    diverged_parent_on_remotes(&fixture);

    assert_ambiguous(&fixture, "child", &["one/parent", "two/parent"]);
}

#[test]
fn a_finished_parent_on_diverged_remotes_is_no_guess() {
    let fixture = fixture();
    diverged_parent_on_remotes(&fixture);
    switch(&fixture, "main");
    for branch in ["one/parent", "two/parent"] {
        squash(&fixture, branch);
    }
    fixture.git(&["push", "-q", "one", "main"]);

    assert_ambiguous(&fixture, "child", &["one/parent", "two/parent"]);
}

#[test]
fn a_finished_parent_on_remotes_is_the_tip_that_contains_the_others() {
    let fixture = fixture();
    add_upstream(&fixture);
    stack(&fixture);
    // `origin`, the first in the order of the refs, is behind on the parent.
    fixture.git(&["push", "-q", "origin", "parent~1:refs/heads/parent"]);
    fixture.git(&["push", "-q", "upstream", "parent"]);
    fixture.git(&["branch", "-q", "-D", "parent"]);
    switch(&fixture, "main");
    squash(&fixture, "upstream/parent");
    fixture.git(&["push", "-q", "origin", "main"]);

    let target = Reason::Target;
    assert_past(
        &fixture,
        "child",
        &["parent"],
        "origin/main",
        "child~1",
        &target,
    );
}

#[test]
fn a_named_base_on_a_remote_without_unlanded_commits_stays() {
    let fixture = fixture();
    fixture.git(&["push", "-q", "origin", "main:develop"]);
    advance_main(&fixture, "m1");
    create(&fixture, "feat", "origin/develop");
    fixture.commit("f1");

    let found = find_with(&fixture, "feat", &["develop"]);
    let Answer::Bases(graph) = found.answer else {
        panic!("{:?}", found.answer);
    };
    let base = only_base(graph);
    assert_eq!(
        (base.name.as_str(), base.fork.to_string(), base.reason),
        (
            "origin/develop",
            rev(&fixture, "feat~1"),
            Reason::Explicit(Setting::Caller)
        )
    );
    assert!(base.finished.is_empty());
}

#[test]
fn an_explicit_name_that_fits_several_refs_is_ambiguous() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["branch", "origin/main", "parent"]);
    fixture.git(&["config", "branch.child.base", "origin/main"]);

    assert_ambiguous(&fixture, "child", &["origin/main", "origin/main"]);
    let graph = graph(&fixture, "child");
    let candidates = &graph.ambiguous[0].candidates;
    let refs: Vec<_> = candidates.iter().map(|c| c.refname.as_str()).collect();
    assert_eq!(refs, ["refs/heads/origin/main", "refs/remotes/origin/main"]);
}

#[test]
fn an_explicit_base_that_is_no_branch_is_gone() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["tag", "v1", "main"]);

    for name in ["v1", "refs/tags/v1", "origin/nowhere", ""] {
        fixture.git(&["config", "branch.child.base", name]);
        let answer = graph(&fixture, "child");
        assert!(answer.bases.is_empty() && answer.must_skip());
        assert!(
            matches!(&answer.notes[..], [Note::ExplicitGone { name: gone, by: Setting::Config }] if gone == name),
            "{name:?}: {answer:?}"
        );
    }
}

#[test]
fn the_base_of_the_caller_applies_to_a_commit_and_to_a_remote_branch() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["push", "-q", "origin", "child"]);
    // The config of the local branch says nothing about the remote one or a commit.
    fixture.git(&["config", "branch.child.base", "nowhere"]);

    for revision in [rev(&fixture, "child"), "origin/child".to_string()] {
        let found = find_with(&fixture, &revision, &["parent"]);
        let Answer::Bases(graph) = found.answer else {
            panic!("{revision}: {:?}", found.answer);
        };
        let base = only_base(graph);
        assert_eq!(
            (base.name.as_str(), base.fork.to_string(), base.reason),
            (
                "parent",
                rev(&fixture, "parent"),
                Reason::Explicit(Setting::Caller)
            ),
            "{revision}"
        );
    }
}

#[test]
fn targets_that_tie_without_a_default_branch_among_them_are_ambiguous() {
    let fixture = fixture();
    fixture.git(&["push", "-q", "origin", "main:release/1", "main:release/2"]);
    advance_main(&fixture, "m1");
    create(&fixture, "fix", "origin/release/1");
    fixture.commit("f1");
    // Without the reflog, only the default branch can settle the tie.
    forget_reflogs(&fixture);
    let default = Reason::Tie;
    assert_base(&fixture, "fix", "origin/main", "fix~1", &default);

    fixture.git(&["remote", "set-head", "origin", "--delete"]);
    assert_ambiguous(
        &fixture,
        "fix",
        &["origin/main", "origin/release/1", "origin/release/2"],
    );
}

#[test]
fn a_revision_that_names_no_commit_is_an_error() {
    let fixture = fixture();
    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");

    for revision in ["nowhere", "main^{tree}", "HEAD~9"] {
        let error = finder.find(revision, &[]).expect_err(revision);
        assert!(
            matches!(&error, Error::UnknownRevision(named) if named == revision),
            "{error}"
        );
    }
}

/// Remove the loose object that `revision` names.
fn lose(fixture: &Fixture, revision: &str) {
    let id = fixture.git(&["rev-parse", revision]);
    let (folder, file) = id.split_at(2);
    let path = fixture.work.join(".git/objects").join(folder).join(file);
    std::fs::remove_file(path).expect("object");
}

fn find_unjudged(fixture: &Fixture, revision: &str) -> (Vec<String>, Vec<String>) {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");
    let found = finder.find(revision, &[]).expect("find");
    let Answer::Bases(graph) = found.answer else {
        panic!("{:?}", found.answer);
    };
    assert!(graph.must_skip(), "{graph:#?}");
    (
        only_candidates(graph),
        found
            .unjudged
            .into_iter()
            .map(|skipped| skipped.name)
            .collect(),
    )
}

#[test]
fn a_branch_that_cannot_be_walked_is_said_and_makes_the_answer_uncertain() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "broken", "main");
    fixture.commit("b1");
    fixture.commit("b2");
    switch(&fixture, "child");
    lose(&fixture, "broken~1");
    // With the reflog, the source is known and the other branch is not asked.
    forget_reflogs(&fixture);

    let (candidates, unjudged) = find_unjudged(&fixture, "child");
    assert_eq!(unjudged, ["broken"]);
    assert_eq!(candidates, ["broken", "parent"]);
}

#[test]
fn a_parent_whose_finished_check_fails_is_not_taken() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "child");
    // The check compares contents; the walk of the history does not need them.
    lose(&fixture, "parent:p2");

    let (candidates, unjudged) = find_unjudged(&fixture, "child");
    assert_eq!(unjudged, ["parent"]);
    assert_eq!(candidates, ["parent"]);
}

#[test]
fn a_branch_that_cannot_be_read_makes_the_answer_uncertain() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["pack-refs", "--all"]);
    let packed = fixture.work.join(".git/packed-refs");
    let mut refs = std::fs::read(&packed).expect("packed-refs");
    // Sorted last, as the file says it is.
    refs.extend_from_slice(rev(&fixture, "main").as_bytes());
    refs.extend_from_slice(b" refs/tags/zz\n");
    let at = refs
        .windows(17)
        .position(|window| window == b"refs/heads/parent")
        .expect("parent");
    refs[at + 16] = 0xff;
    std::fs::write(&packed, refs).expect("write");

    let (candidates, unjudged) = find_unjudged(&fixture, "child");
    assert_eq!(unjudged, ["paren\u{fffd}"]);
    assert_eq!(candidates, ["origin/main"]);
}

#[test]
fn one_finder_answers_as_a_new_one_each_time() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "HEAD");
    fixture.commit("t1");
    switch(&fixture, "main");
    squash(&fixture, "parent");
    fixture.git(&["push", "-q", "origin", "main"]);
    fixture.git(&["branch", "lone", "child~1"]);
    fixture.git(&["config", "branch.lone.base", "lone"]);

    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");
    let revisions = ["top", "child", "lone", "parent", "main", "child~1"];
    for revision in revisions.iter().chain(revisions.iter().rev()) {
        let kept = finder.find(revision, &[]).expect("find");
        let new = find(&fixture, revision);
        assert_eq!(
            format!("{:?}", kept.answer),
            format!("{:?}", new.answer),
            "{revision}"
        );
    }
}

#[test]
fn the_lower_branch_of_a_squashed_stack_is_finished_too() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "HEAD");
    fixture.commit("t1");
    switch(&fixture, "main");
    // `parent` and `child` land as one commit, which leaves `parent` `stacked`.
    squash(&fixture, "child");
    fixture.git(&["push", "-q", "origin", "main"]);

    let passed = ["child", "parent"];
    assert_past(&fixture, "top", &passed, "origin/main", "child", &CREATED);
    assert_replays(&fixture, "top", &["t1"]);
}

#[test]
fn a_rewritten_explicit_base_gives_the_fork_of_its_earlier_tip() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "parent");
    fixture.git(&["rebase", "-q", "main"]);
    fixture.git(&["config", "branch.child.base", "parent"]);

    let config = Reason::Explicit(Setting::Config);
    assert_base(&fixture, "child", "parent", "child~1", &config);
    assert_replays(&fixture, "child", &["c1"]);
}

#[test]
fn an_explicit_remote_branch_is_taken_as_it_is_named() {
    let fixture = fixture();
    stack(&fixture);
    fixture.git(&["push", "-q", "origin", "parent"]);
    let config = Reason::Explicit(Setting::Config);
    for name in ["origin/parent", "refs/remotes/origin/parent"] {
        fixture.git(&["config", "branch.child.base", name]);
        assert_base(&fixture, "child", "origin/parent", "parent", &config);
    }
}

#[test]
fn a_name_that_is_a_remote_branch_and_one_on_another_remote_is_ambiguous() {
    let fixture = fixture();
    add_upstream(&fixture);
    stack(&fixture);
    fixture.git(&["push", "-q", "origin", "parent"]);
    // A branch of `upstream` that is called like the remote-tracking branch of `origin`.
    fixture.git(&["push", "-q", "upstream", "parent:refs/heads/origin/parent"]);
    fixture.git(&["config", "branch.child.base", "origin/parent"]);

    assert_ambiguous(
        &fixture,
        "child",
        &["upstream/origin/parent", "origin/parent"],
    );
}

#[test]
fn an_explicit_base_without_common_history_is_said() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "--orphan", "alone"]);
    fixture.commit("a1");
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    let Answer::Bases(answer) = find_with(&fixture, "feat", &["alone"]).answer else {
        panic!("protected");
    };
    assert!(answer.bases.is_empty() && answer.must_skip());
    let name = Some("alone".to_string());
    assert_eq!(answer.notes, [Note::NoCommonHistory { name }]);
}

#[test]
fn an_explicit_base_whose_finished_check_fails_is_not_taken() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "child");
    fixture.git(&["config", "branch.child.base", "parent"]);
    lose(&fixture, "parent:p2");

    let (candidates, unjudged) = find_unjudged(&fixture, "child");
    assert_eq!(
        (candidates, unjudged),
        (vec!["parent".to_string()], vec!["parent".to_string()])
    );
}

#[test]
fn a_moved_parent_whose_finished_check_fails_leaves_the_answer_open() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    advance_main(&fixture, "m1");
    switch(&fixture, "child");
    forget_reflogs(&fixture);
    lose(&fixture, "parent:p3");

    let (candidates, unjudged) = find_unjudged(&fixture, "child");
    assert_eq!(unjudged, ["parent"]);
    assert_eq!(candidates, ["parent", "origin/main"]);
}

#[test]
fn a_remote_only_branch_of_unknown_relation_is_listed_by_its_remote_name() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    fixture.git(&["push", "-q", "origin", "parent"]);
    switch(&fixture, "child");
    fixture.git(&["branch", "-q", "-D", "parent"]);
    forget_reflogs(&fixture);

    assert_ambiguous(&fixture, "child", &["origin/parent", "origin/main"]);
}

#[test]
fn an_unknown_branch_and_tied_targets_are_all_candidates() {
    let fixture = fixture();
    without_preferred_remotes(&fixture);
    stack(&fixture);
    switch(&fixture, "parent");
    fixture.commit("p3");
    switch(&fixture, "child");
    forget_reflogs(&fixture);
    diverge(&fixture, "one");
    diverge(&fixture, "two");
    switch(&fixture, "child");

    assert_ambiguous(&fixture, "child", &["parent", "one/main", "two/main"]);
}

#[test]
fn the_same_commit_on_remotes_without_a_preferred_one_is_one_target() {
    let fixture = fixture();
    without_preferred_remotes(&fixture);
    create(&fixture, "feat", "main");
    fixture.commit("f1");

    assert_base(&fixture, "feat", "one/main", "main", &CREATED);
}

#[test]
fn the_default_branch_of_any_remote_settles_a_tie_when_all_agree() {
    let fixture = fixture();
    without_preferred_remotes(&fixture);
    fixture.git(&["push", "-q", "one", "main:release/1"]);
    fixture.git(&["remote", "set-head", "one", "main"]);
    fixture.git(&["remote", "set-head", "two", "main"]);
    create(&fixture, "feat", "main");
    fixture.commit("f1");
    forget_reflogs(&fixture);

    let default = Reason::Tie;
    assert_base(&fixture, "feat", "one/main", "main", &default);
}

#[test]
fn a_rewritten_protected_base_counts_with_its_earlier_tip_as_source_and_as_explicit_base() {
    let fixture = fixture();
    fixture.git(&["config", "workpot-git.protected", "keep"]);
    create(&fixture, "keep", "main");
    fixture.commit("k1");
    create(&fixture, "child", "keep");
    fixture.commit("c1");
    let old = rev(&fixture, "keep");
    switch(&fixture, "keep");
    fixture.git(&["commit", "-q", "--amend", "-m", "k1 again"]);

    for explicit in [false, true] {
        if explicit {
            fixture.git(&["config", "branch.child.base", "keep"]);
        }
        let base = base_of(&fixture, "child");
        assert_eq!(
            (base.name.as_str(), base.fork.to_string()),
            ("keep", old.clone()),
            "explicit: {explicit}"
        );
        assert_replays(&fixture, "child", &["c1"]);
    }
}

#[test]
fn a_pushed_copy_that_is_behind_is_still_the_branch_itself() {
    let fixture = fixture();
    create(&fixture, "mine", "main");
    fixture.commit("c1");
    fixture.git(&["push", "-q", "-u", "origin", "mine"]);
    fixture.commit("c2");
    forget_reflogs(&fixture);

    assert_base(&fixture, "mine", "origin/main", "main", &Reason::Target);
}

/// `other` was at a commit of `mine`, then held all of `mine`, and was rebased off it: its tips
/// disagree about the direction, so it is no parent for having been part of `mine`.
#[test]
fn a_branch_that_contained_the_ref_before_a_rebase_is_of_unknown_relation() {
    let fixture = fixture();
    create(&fixture, "mine", "main");
    commit_at(&fixture, "m1", 1);
    let first = rev(&fixture, "mine");
    commit_at(&fixture, "m2", 2);
    create(&fixture, "other", &first);
    fixture.git(&["commit", "-q", "--amend", "-m", "m1 again"]);
    fixture.git(&["merge", "-q", "--no-edit", "mine"]);
    commit_at(&fixture, "o1", 3);
    advance_main(&fixture, "m3");
    switch(&fixture, "other");
    fixture.git(&["rebase", "-q", "main"]);
    for log in ["logs/HEAD", "logs/refs/heads/mine"] {
        std::fs::remove_file(fixture.work.join(".git").join(log)).expect("log");
    }

    assert_ambiguous(&fixture, "mine", &["other", "origin/main"]);
}

/// The lower branch of a squashed stack is finished also when `main` has changed its file since:
/// only the branch above shows that.
#[test]
fn a_parent_that_landed_only_as_part_of_a_squashed_stack_is_finished() {
    let fixture = fixture();
    stack(&fixture);
    create(&fixture, "top", "parent");
    fixture.commit("t1");
    switch(&fixture, "main");
    squash(&fixture, "child");
    std::fs::write(fixture.work.join("p1"), "changed since").expect("write");
    fixture.git(&["commit", "-q", "-a", "-m", "change p1"]);
    fixture.git(&["push", "-q", "origin", "main"]);

    assert_past(
        &fixture,
        "top",
        &["parent"],
        "origin/main",
        "parent",
        &CREATED,
    );
}

#[test]
fn a_base_is_below_one_that_it_is_a_base_of_through_others() {
    let fixture = fixture();
    create(&fixture, "a", "main");
    fixture.commit("a1");
    create(&fixture, "b", "a");
    fixture.commit("b1");
    create(&fixture, "c", "b");
    fixture.commit("c1");
    create(&fixture, "mine", "c");
    fixture.commit("own1");
    // `b` is left out of the list: `a` is below `c` all the same.
    for name in ["c", "a"] {
        fixture.git(&["config", "--add", "branch.mine.base", name]);
    }

    let graph = assert_bases(&fixture, "mine", &["a", "c"], &["c"]);

    assert_eq!(named(&graph, "c").below, ["a"]);
}
