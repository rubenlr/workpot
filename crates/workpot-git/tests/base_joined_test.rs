//! Branches that were merged into a branch: every way git and the hosts merge, which bases that
//! gives, their order, which are merged, and what those are behind.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture};
use workpot_git::base::{Behind, Doubt, Graph, Note, Reason, Setting};

const RELEASE: &str = "origin/release/2.0";
const FEATURE: &str = "feat/my-new-feature";

fn joined(fixture: &Fixture, commit: &str) -> Reason {
    Reason::Joined(rev(fixture, commit).parse().expect("oid"))
}

fn merge(fixture: &Fixture, args: &[&str]) {
    let mut all = vec!["merge", "-q", "--no-edit"];
    all.extend(args);
    fixture.git(&all);
}

fn push(fixture: &Fixture, name: &str) {
    fixture.git(&["push", "-q", "origin", name]);
}

/// `name` from `main` with one commit; `back` is checked out afterwards.
fn side(fixture: &Fixture, name: &str, back: &str) {
    create(fixture, name, "main");
    fixture.commit(&name.replace('/', "-"));
    switch(fixture, back);
}

/// `mine` from `main`; `release/2.0`, cut earlier and behind `main`, merged in; then a feature
/// branch.
fn example(fixture: &Fixture) {
    create(fixture, "release/2.0", "main");
    fixture.commit("r1");
    push(fixture, "release/2.0");
    advance_main(fixture, "m1");
    create(fixture, "mine", "main");
    fixture.commit("own1");
    create(fixture, FEATURE, "main");
    fixture.commit("f1");
    switch(fixture, "mine");
    merge(fixture, &["release/2.0"]);
    merge(fixture, &[FEATURE]);
}

fn assert_example(fixture: &Fixture, behind: usize) -> Graph {
    let graph = assert_bases(
        fixture,
        "mine",
        &["origin/main", RELEASE, FEATURE],
        &[RELEASE, FEATURE],
    );
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
    let release = named(&graph, RELEASE);
    assert_eq!(release.below, ["origin/main"]);
    let lacks = Behind {
        name: "origin/main".to_string(),
        commits: behind,
    };
    assert_eq!(release.behind, [lacks]);
    assert_eq!(named(&graph, FEATURE).below, ["origin/main"]);
    graph
}

#[test]
fn the_source_and_both_merged_branches_are_bases_also_after_all_moved_on() {
    let fixture = fixture();
    example(&fixture);
    let graph = assert_example(&fixture, 1);
    assert_eq!(named(&graph, "origin/main").reason, CREATED);
    assert_eq!(named(&graph, RELEASE).reason, joined(&fixture, "mine~1"));
    assert_eq!(named(&graph, FEATURE).reason, joined(&fixture, "mine"));

    advance_main(&fixture, "m2");
    switch(&fixture, "release/2.0");
    fixture.commit("r2");
    push(&fixture, "release/2.0");
    switch(&fixture, FEATURE);
    fixture.commit("f2");
    switch(&fixture, "mine");

    let graph = assert_example(&fixture, 2);
    // Each fork commit is the last one that was merged.
    assert_eq!(
        named(&graph, RELEASE).fork.to_string(),
        rev(&fixture, "release/2.0~1")
    );
    let feature = named(&graph, FEATURE);
    assert_eq!(
        feature.fork.to_string(),
        rev(&fixture, "feat/my-new-feature~1")
    );

    forget_reflogs(&fixture);
    let graph = assert_example(&fixture, 2);
    assert_eq!(named(&graph, "origin/main").reason, Reason::Target);
}

#[test]
fn a_release_that_has_all_of_main_is_behind_nothing() {
    let fixture = fixture();
    advance_main(&fixture, "m1");
    create(&fixture, "release/2.0", "main");
    fixture.commit("r1");
    push(&fixture, "release/2.0");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["release/2.0"]);

    let graph = assert_bases(&fixture, "mine", &["origin/main", RELEASE], &[RELEASE]);
    assert!(named(&graph, RELEASE).behind.is_empty(), "{graph:#?}");
}

#[test]
fn every_kind_of_merge_of_a_branch_joins_it() {
    let merges: [(&str, &[&str]); 7] = [
        ("plain", &["merge", "-q", "--no-edit", "x"]),
        (
            "no fast-forward",
            &["merge", "-q", "--no-edit", "--no-ff", "x"],
        ),
        ("remote name", &["merge", "-q", "--no-edit", "origin/x"]),
        (
            "pull",
            &["pull", "-q", "--no-rebase", "--no-edit", "origin", "x"],
        ),
        (
            "own message",
            &["merge", "-q", "-m", "take the parser", "x"],
        ),
        ("tip by hash", &["merge", "-q", "--no-edit", "x~0"]),
        ("full ref", &["merge", "-q", "--no-edit", "refs/heads/x"]),
    ];
    for (how, command) in merges {
        let fixture = fixture();
        side(&fixture, "x", "main");
        push(&fixture, "x");
        create(&fixture, "mine", "main");
        fixture.commit("own1");
        fixture.git(command);

        for reflog in [true, false] {
            if !reflog {
                forget_reflogs(&fixture);
            }
            let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
            assert!(
                !graph.must_skip() && graph.notes.is_empty(),
                "{how}: {graph:#?}"
            );
            assert_eq!(named(&graph, "x").reason, joined(&fixture, "mine"), "{how}");
        }
    }
}

#[test]
fn a_merge_that_stopped_for_a_conflict_joins_the_branch() {
    let fixture = fixture();
    create(&fixture, "x", "main");
    std::fs::write(fixture.work.join("same"), "theirs").expect("write");
    fixture.git(&["add", "same"]);
    fixture.git(&["commit", "-q", "-m", "x1"]);
    create(&fixture, "mine", "main");
    fixture.commit("same");
    assert!(
        !try_git(&fixture, &["merge", "x"]),
        "a conflict was expected"
    );
    fixture.git(&["add", "same"]);
    fixture.git(&["commit", "-q", "--no-edit"]);

    assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
}

#[test]
fn a_fast_forward_joins_the_branch_and_only_it() {
    let fixture = fixture();
    side(&fixture, "deeper", "main");
    create(&fixture, "x", "main");
    fixture.commit("x1");
    merge(&fixture, &["deeper"]);
    create(&fixture, "mine", "main");
    merge(&fixture, &["x"]);

    // `deeper` was merged into `x`, not into `mine`: it is a base of `x`.
    let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
    assert_eq!(named(&graph, "x").reason, joined(&fixture, "x"));
    assert_bases(&fixture, "x", &["origin/main", "deeper"], &["deeper"]);
}

#[test]
fn a_merged_branch_brings_what_it_merged_as_its_own_bases() {
    let fixture = fixture();
    side(&fixture, "deeper", "main");
    create(&fixture, "x", "main");
    fixture.commit("x1");
    merge(&fixture, &["deeper"]);
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);

    assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
}

#[test]
fn an_octopus_merge_joins_every_branch() {
    let fixture = fixture();
    side(&fixture, "a", "main");
    side(&fixture, "b", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["a", "b"]);

    for reflog in [true, false] {
        if !reflog {
            forget_reflogs(&fixture);
        }
        let graph = assert_bases(&fixture, "mine", &["origin/main", "a", "b"], &["a", "b"]);
        assert!(!graph.must_skip(), "{graph:#?}");
    }
}

#[test]
fn messages_of_a_host_say_which_of_two_branches_was_merged() {
    for message in [
        "Merge pull request #1 from someone/x",
        "Merge branch 'x' into 'mine'",
        "Merge pull request #1 in PRJ/repo from x to mine",
    ] {
        let fixture = fixture();
        side(&fixture, "x", "main");
        fixture.git(&["branch", "copy", "x"]);
        create(&fixture, "mine", "main");
        fixture.commit("own1");
        fixture.git(&["merge", "-q", "-m", message, "x~0"]);
        forget_reflogs(&fixture);

        assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
    }
}

#[test]
fn two_branches_that_both_have_the_merged_commit_and_no_name_are_ambiguous() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    fixture.git(&["branch", "copy", "x"]);
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    fixture.git(&["merge", "-q", "-m", "work", "x~0"]);
    forget_reflogs(&fixture);

    let graph = graph(&fixture, "mine");
    let doubt = &graph.ambiguous[0];
    assert_eq!(
        doubt.doubt,
        Doubt::Merge(rev(&fixture, "mine").parse().expect("oid"))
    );
    let names: Vec<_> = doubt.candidates.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["copy", "x"]);
    assert!(graph.must_skip());
}

#[test]
fn a_target_merged_long_ago_is_preferred_over_the_branches_cut_from_it() {
    let fixture = fixture();
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    advance_main(&fixture, "m1");
    side(&fixture, "later", "mine");
    fixture.git(&["merge", "-q", "-m", "catch up", "main"]);
    forget_reflogs(&fixture);

    let graph = assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");

    // A release cut after that fits as well: the message alone tells them apart.
    fixture.git(&["push", "-q", "origin", "main:release/1"]);
    let graph = self::graph(&fixture, "mine");
    assert!(
        matches!(graph.ambiguous.first(), Some(a) if matches!(a.doubt, Doubt::Merge(_))),
        "{graph:#?}"
    );
}

#[test]
fn a_merge_of_the_own_branch_is_no_base_but_what_it_merged_is() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    fixture.git(&["push", "-q", "-u", "origin", "mine"]);
    // Somebody else merges `x` into the branch and pushes.
    push(&fixture, "x");
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    let other = root.join("other");
    fixture.git_in(&other, &["switch", "-q", "mine"]);
    fixture.git_in(&other, &["merge", "-q", "--no-edit", "origin/x"]);
    fixture.git_in(&other, &["push", "-q", "origin", "mine"]);
    fixture.commit("own2");
    fixture.git(&["pull", "-q", "--no-rebase", "--no-edit"]);

    for reflog in [true, false] {
        if !reflog {
            forget_reflogs(&fixture);
        }
        let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
        assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
    }
}

#[test]
fn a_merged_branch_that_is_gone_is_said_only_when_its_work_has_not_landed() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    switch(&fixture, "main");
    fixture.git(&["branch", "-q", "-D", "x"]);

    let graph = assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
    let commit = rev(&fixture, "mine").parse().expect("oid");
    let name = Some("x".to_string());
    assert_eq!(graph.notes, [Note::MergedGone { name, commit }]);
    assert!(!graph.must_skip());

    squash(&fixture, "mine~0^2");
    push(&fixture, "main");
    let graph = assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
    assert!(graph.notes.is_empty(), "{graph:#?}");
}

/// A branch on top of the deleted one has the merged commit too; the name keeps it out.
#[test]
fn a_child_of_a_merged_branch_that_is_gone_is_not_taken_for_it() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "on-x", "x");
    fixture.commit("y1");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    fixture.git(&["branch", "-q", "-D", "x"]);

    let graph = graph(&fixture, "mine");
    let names: Vec<_> = graph.ambiguous[0]
        .candidates
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["on-x"]);
    assert_eq!(graph.bases.len(), 1, "{graph:#?}");
}

#[test]
fn a_finished_merged_branch_is_replaced_by_its_bases() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "x", "parent");
    fixture.commit("x1");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    switch(&fixture, "main");
    squash(&fixture, "x~1");
    squash(&fixture, "x");
    fixture.git(&["branch", "-q", "-D", "parent"]);
    push(&fixture, "main");

    // `origin/main` is there once, with the later fork commit.
    let graph = assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
    let main = named(&graph, "origin/main");
    assert_eq!(main.fork.to_string(), rev(&fixture, "x"));
    assert_eq!(main.finished, ["x", "parent"]);
}

#[test]
fn two_branches_that_were_merged_into_each_other_have_no_order() {
    let fixture = fixture();
    side(&fixture, "other", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["other"]);
    switch(&fixture, "other");
    fixture.commit("o2");
    merge(&fixture, &["mine~1"]);
    fixture.git(&[
        "commit",
        "-q",
        "--amend",
        "-m",
        "Merge branch 'mine' into other",
    ]);

    for (of, base) in [("mine", "other"), ("other", "mine")] {
        forget_reflogs(&fixture);
        let graph = graph(&fixture, of);
        assert_eq!(
            graph.unordered,
            [[of.to_string(), base.to_string()]],
            "{graph:#?}"
        );
        assert!(graph.must_skip());
    }
}

#[test]
fn a_sibling_merged_into_a_stack_is_above_the_parent_and_says_what_it_lacks() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "sibling", "parent");
    fixture.commit("s1");
    create(&fixture, "mine", "parent");
    fixture.commit("own1");
    merge(&fixture, &["sibling"]);
    switch(&fixture, "parent");
    fixture.commit("p2");

    let graph = assert_bases(&fixture, "mine", &["parent", "sibling"], &["sibling"]);
    let lacks = Behind {
        name: "parent".to_string(),
        commits: 1,
    };
    assert_eq!(named(&graph, "sibling").behind, [lacks]);
}

#[test]
fn a_merged_branch_that_was_rebased_gives_the_fork_of_its_earlier_tip() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    advance_main(&fixture, "m1");
    switch(&fixture, "x");
    fixture.git(&["rebase", "-q", "main"]);

    let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
    assert_eq!(
        named(&graph, "x").fork.to_string(),
        rev(&fixture, "mine~0^2")
    );
}

#[test]
fn explicit_bases_are_the_whole_list_and_are_put_in_order() {
    let fixture = fixture();
    example(&fixture);
    fixture.git(&["config", "--add", "branch.mine.base", FEATURE]);
    fixture.git(&["config", "--add", "branch.mine.base", "release/2.0"]);
    fixture.git(&["config", "--add", "branch.mine.base", "main"]);

    let graph = assert_bases(
        &fixture,
        "mine",
        &["origin/main", RELEASE, FEATURE],
        &[RELEASE, FEATURE],
    );
    let config = Reason::Explicit(Setting::Config);
    assert!(
        graph.bases.iter().all(|base| base.reason == config),
        "{graph:#?}"
    );

    // A merge that was meant once can be left out.
    fixture.git(&["config", "--unset", "branch.mine.base", "release"]);
    assert_bases(&fixture, "mine", &["origin/main", FEATURE], &[FEATURE]);
}

#[test]
fn a_branch_that_was_rebased_off_its_source_is_ambiguous() {
    let fixture = fixture();
    stack(&fixture);
    advance_main(&fixture, "m1");
    switch(&fixture, "child");
    fixture.git(&["rebase", "-q", "--onto", "main", "parent"]);

    let graph = graph(&fixture, "child");
    assert_eq!(graph.ambiguous[0].doubt, Doubt::Source);
    let names: Vec<_> = graph.ambiguous[0]
        .candidates
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["parent", "origin/main"]);
    assert!(graph.bases.is_empty());
}

#[test]
fn a_source_that_was_deleted_after_it_landed_gives_the_fork_at_the_start() {
    let fixture = fixture();
    stack(&fixture);
    switch(&fixture, "main");
    fixture.git(&["branch", "-q", "-D", "parent"]);

    let graph = assert_bases(&fixture, "child", &["origin/main"], &["origin/main"]);
    let name = "parent".to_string();
    assert_eq!(graph.notes, [Note::SourceGone { name }]);

    squash(&fixture, "child~1");
    push(&fixture, "main");
    let graph = assert_bases(&fixture, "child", &["origin/main"], &["origin/main"]);
    assert!(graph.notes.is_empty(), "{graph:#?}");
    let main = named(&graph, "origin/main");
    assert_eq!(main.fork.to_string(), rev(&fixture, "child~1"));
    assert_eq!(main.finished, ["parent"]);
}

/// Which of two bases is below the other is not known when the bases of one are not.
#[test]
fn an_unclear_base_of_a_base_makes_the_order_a_doubt() {
    let fixture = fixture();
    create(&fixture, "parent", "main");
    fixture.commit("p1");
    create(&fixture, "x", "parent");
    fixture.commit("x1");
    switch(&fixture, "parent");
    fixture.commit("p2");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["parent"]);
    merge(&fixture, &["x"]);
    switch(&fixture, "x");
    // With the reflog, `parent` is below `x`.
    let graph = assert_bases(&fixture, "mine", &["origin/main", "parent", "x"], &["x"]);
    assert!(!graph.must_skip(), "{graph:#?}");

    forget_reflogs(&fixture);
    let graph = self::graph(&fixture, "mine");
    let doubted = graph
        .ambiguous
        .iter()
        .any(|a| a.doubt == Doubt::Order("x".to_string()));
    assert!(doubted && graph.must_skip(), "{graph:#?}");
}

#[test]
fn a_pull_with_options_that_take_a_value_names_only_the_branch() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    push(&fixture, "x");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    fixture.git(&[
        "pull",
        "-q",
        "--no-rebase",
        "--no-edit",
        "-X",
        "theirs",
        "origin",
        "x",
    ]);

    let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
}

#[test]
fn a_merge_of_a_tag_joins_the_branch_that_has_the_tagged_commit() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    fixture.git(&["tag", "v1", "x"]);
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["v1"]);

    for reflog in [true, false] {
        if !reflog {
            forget_reflogs(&fixture);
        }
        let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
        assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
    }
}

#[test]
fn a_merged_branch_stays_a_base_after_the_own_work_was_fast_forwarded_into_main() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    switch(&fixture, "main");
    merge(&fixture, &["mine"]);
    push(&fixture, "main");
    switch(&fixture, "mine");
    fixture.commit("own2");
    switch(&fixture, "x");
    fixture.commit("x2");

    assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
}

#[test]
fn a_merged_branch_stays_a_base_after_a_fast_forward_to_one_that_had_merged_this() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["x"]);
    create(&fixture, "y", "main");
    fixture.commit("y1");
    merge(&fixture, &["mine"]);
    switch(&fixture, "mine");
    merge(&fixture, &["y"]);

    // `y` has `mine` as a base too, so those two have no order.
    let graph = graph(&fixture, "mine");
    let mut names: Vec<_> = graph.bases.iter().map(|b| b.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["origin/main", "x", "y"], "{graph:#?}");
    assert_eq!(graph.unordered, [["mine", "y"]], "{graph:#?}");
}

/// `mine` with a part of its work on `part`, which was made from it and is checked out.
fn part_of_the_work(fixture: &Fixture) {
    create(fixture, "mine", "main");
    fixture.commit("own1");
    create(fixture, "part", "mine");
    fixture.commit("s1");
}

/// `mine` has `main` alone as its base, and is the base of `part`, which is above it.
#[track_caller]
fn assert_is_the_base_of(fixture: &Fixture, mine: &str, part: &str) {
    let graph = assert_bases(fixture, mine, &["origin/main"], &["origin/main"]);
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
    let graph = assert_bases(fixture, part, &[mine], &[mine]);
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
}

#[test]
fn a_branch_made_from_this_one_and_merged_back_is_no_base_of_it() {
    for way in ["--no-ff", "--ff"] {
        let fixture = fixture();
        part_of_the_work(&fixture);
        switch(&fixture, "mine");
        merge(&fixture, &[way, "part"]);

        assert_is_the_base_of(&fixture, "mine", "part");
        // Both move on.
        fixture.commit("s2");
        switch(&fixture, "mine");
        fixture.commit("own2");
        assert_is_the_base_of(&fixture, "mine", "part");
    }
}

#[test]
fn a_branch_made_from_this_one_is_known_through_a_rename() {
    let fixture = fixture();
    part_of_the_work(&fixture);
    switch(&fixture, "mine");
    merge(&fixture, &["--no-ff", "part"]);
    fixture.commit("own2");
    fixture.git(&["branch", "-m", "part", "piece"]);
    assert_is_the_base_of(&fixture, "mine", "piece");

    fixture.git(&["branch", "-m", "mine", "ours"]);
    assert_is_the_base_of(&fixture, "ours", "piece");
}

#[test]
fn a_grandchild_that_is_merged_back_is_no_base_either() {
    let fixture = fixture();
    part_of_the_work(&fixture);
    create(&fixture, "deeper", "part");
    fixture.commit("d1");
    switch(&fixture, "mine");
    merge(&fixture, &["--no-ff", "deeper"]);

    let graph = assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
    assert!(!graph.must_skip() && graph.notes.is_empty(), "{graph:#?}");
    let graph = assert_bases(&fixture, "deeper", &["part"], &["part"]);
    assert!(!graph.must_skip(), "{graph:#?}");
}

/// Without the reflogs nothing says which one was made from which: the merge alone counts, and
/// once both have moved on the order is in doubt.
#[test]
fn without_the_reflog_a_part_that_was_merged_back_is_joined_until_that_is_in_doubt() {
    let fixture = fixture();
    part_of_the_work(&fixture);
    switch(&fixture, "mine");
    merge(&fixture, &["--no-ff", "part"]);
    fixture.commit("own2");
    forget_reflogs(&fixture);

    let graph = assert_bases(&fixture, "mine", &["origin/main", "part"], &["part"]);
    assert!(!graph.must_skip(), "{graph:#?}");

    switch(&fixture, "part");
    fixture.commit("s2");
    let graph = self::graph(&fixture, "mine");
    assert!(graph.must_skip(), "{graph:#?}");
}

/// `x` with a commit of its own, merged into `mine` with `message`; `other` lacks that commit.
fn merged_with(message: &str) -> Fixture {
    let fixture = fixture();
    side(&fixture, "x", "main");
    side(&fixture, "other", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    fixture.git(&["merge", "-q", "-m", message, "x"]);
    fixture
}

#[test]
fn a_message_that_names_another_branch_never_selects_it() {
    // A real branch, a target, a name that no branch has, and one that is odd.
    for name in ["other", "main", "gone", "$(touch${IFS}pwned)"] {
        let fixture = merged_with(&format!("Merge branch '{name}' into mine"));
        // The reflog says what was merged.
        assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);

        forget_reflogs(&fixture);
        let graph = graph(&fixture, "mine");
        assert!(graph.must_skip(), "{name}: {graph:#?}");
        let selected: Vec<&str> = graph.bases.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(selected, ["origin/main"], "{name}");
        let listed: Vec<&str> = graph.ambiguous[0]
            .candidates
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert!(listed.contains(&"x"), "{name}: {listed:?}");
    }
}

#[test]
fn a_message_that_names_the_branch_itself_is_that_of_a_pull() {
    let fixture = merged_with("Merge branch 'mine' of git.example.com:acme/platform into mine");
    assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);

    // Without the reflog it reads as a merge of the own branch: nothing of another one is taken.
    forget_reflogs(&fixture);
    assert_bases(&fixture, "mine", &["origin/main"], &["origin/main"]);
}

#[test]
fn a_merge_of_a_commit_by_its_id_joins_the_branch_that_has_it() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    let commit = rev(&fixture, "x");
    merge(&fixture, &["--no-ff", &commit]);
    assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);

    forget_reflogs(&fixture);
    let graph = assert_bases(&fixture, "mine", &["origin/main", "x"], &["x"]);
    assert!(!graph.must_skip(), "{graph:#?}");
}

/// Git itself, on a copy: merging the top bases in their order gives a branch that has every one
/// of them.
#[test]
fn merging_the_top_bases_in_order_brings_every_base() {
    let fixture = fixture();
    example(&fixture);
    advance_main(&fixture, "m2");
    switch(&fixture, "release/2.0");
    fixture.commit("r2");
    push(&fixture, "release/2.0");
    switch(&fixture, FEATURE);
    fixture.commit("f2");
    switch(&fixture, "mine");
    let graph = assert_example(&fixture, 2);

    for base in graph.top() {
        merge(&fixture, &[&base.refname]);
    }

    for name in [RELEASE, FEATURE] {
        let missing = format!("HEAD..{name}");
        assert_eq!(
            fixture.git(&["rev-list", "--count", &missing]),
            "0",
            "{name}"
        );
    }
    // `m2` is not in a top base: it arrives when the lower one has merged it.
    let of_main = fixture.git(&["log", "--format=%s", "HEAD..origin/main"]);
    assert_eq!(of_main, "m2");
}

#[test]
fn a_merged_commit_that_no_branch_and_no_name_claims_is_said_unless_it_landed() {
    for landed in [false, true] {
        let fixture = fixture();
        side(&fixture, "x", "main");
        create(&fixture, "mine", "main");
        fixture.commit("own1");
        let commit = rev(&fixture, "x");
        fixture.git(&["merge", "-q", "-m", "work", &commit]);
        if landed {
            switch(&fixture, "main");
            squash(&fixture, "x");
            fixture.git(&["push", "-q", "origin", "main"]);
        }
        fixture.git(&["branch", "-q", "-D", "x"]);
        forget_reflogs(&fixture);

        let graph = graph(&fixture, "mine");
        let gone = Note::MergedGone {
            name: None,
            commit: rev(&fixture, "mine").parse().expect("oid"),
        };
        let expected = if landed { vec![] } else { vec![gone] };
        assert_eq!(graph.notes, expected, "landed: {landed}: {graph:#?}");
    }
}

#[test]
fn bases_that_were_merged_into_each_other_end_the_way_down() {
    let fixture = fixture();
    side(&fixture, "x", "main");
    side(&fixture, "y", "main");
    switch(&fixture, "x");
    merge(&fixture, &["--no-ff", "y~0"]);
    switch(&fixture, "y");
    merge(&fixture, &["--no-ff", "x~1"]);
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["--no-ff", "x"]);
    merge(&fixture, &["--no-ff", "y"]);

    let graph = within_a_minute(move || self::graph(&fixture, "mine"));

    let names: Vec<&str> = graph.bases.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["origin/main", "x", "y"], "{graph:#?}");
    let [each_other] = &graph.unordered[..] else {
        panic!("{graph:#?}");
    };
    assert!(each_other.contains(&"x".to_string()) && each_other.contains(&"y".to_string()));
}

/// A name that was used again: the reflogs say that each was made from the other.
#[test]
fn branches_that_were_created_from_each_other_end_the_search_for_parts() {
    let fixture = fixture();
    create(&fixture, "a", "main");
    fixture.commit("a1");
    create(&fixture, "b", "a");
    fixture.commit("b1");
    switch(&fixture, "main");
    fixture.git(&["branch", "-q", "-D", "a"]);
    create(&fixture, "a", "b");
    fixture.commit("a2");
    create(&fixture, "mine", "main");
    fixture.commit("own1");
    merge(&fixture, &["--no-ff", "a"]);

    let graph = within_a_minute(move || self::graph(&fixture, "mine"));

    assert!(graph.bases.iter().any(|b| b.name == "a"), "{graph:#?}");
}
