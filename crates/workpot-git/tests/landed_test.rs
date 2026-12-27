//! What proves that a branch landed by a rebase or a squash, and what must not.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::path::Path;
use workpot_git::Oid;
use workpot_git::branches::Branches;
use workpot_git::landed::{Checker, How, Proof};
use workpot_git::leftovers::{Listing, list};
use workpot_git::repo::Repo;

/// Twenty lines, so that changes far apart do not touch.
const BASE: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np\nq\nr\ns\nt\n";

fn write(repo: &Fixture, file: &str, content: &str) {
    std::fs::write(repo.work.join(file), content).expect("write");
}

fn commit_file(repo: &Fixture, file: &str, content: &str) {
    write(repo, file, content);
    repo.git(&["add", "--", file]);
    repo.git(&["commit", "-q", "-m", file]);
}

/// Put files on `main` and push them.
fn on_main(repo: &Fixture, files: &[(&str, &str)]) {
    repo.git(&["switch", "-q", "main"]);
    for (file, content) in files {
        commit_file(repo, file, content);
    }
    repo.git(&["push", "-q", "origin", "main"]);
}

/// A branch from where `from` is, with one commit for each content.
fn branch(repo: &Fixture, name: &str, from: &str, commits: &[(&str, &str)]) {
    repo.git(&["switch", "-q", "-c", name, from]);
    for (file, content) in commits {
        commit_file(repo, file, content);
    }
    repo.git(&["switch", "-q", "main"]);
}

/// The whole branch as one commit on `main`, as a host does it.
fn squash(repo: &Fixture, name: &str) {
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["merge", "-q", "--squash", name]);
    repo.git(&["commit", "-q", "-m", "squashed"]);
    repo.git(&["push", "-q", "origin", "main"]);
}

/// Each commit of the branch as a commit on `main`.
fn cherry_pick(repo: &Fixture, range: &str) {
    repo.git(&["switch", "-q", "main"]);
    // `-x` writes where it came from: without it, a pick onto the same parent within one second
    // is the same commit, and the work would have landed by reachability.
    repo.git(&["cherry-pick", "-x", "--allow-empty", range]);
    repo.git(&["push", "-q", "origin", "main"]);
}

fn listing(folder: &Path) -> Listing {
    let repo = Repo::discover(folder).expect("repo");
    list(&repo, &Branches::read(&repo, &[]).expect("branches"))
}

fn labels_in(folder: &Path) -> Vec<(String, &'static str)> {
    let listing = listing(folder);
    assert!(listing.skipped.is_empty(), "{:?}", listing.skipped);
    assert!(listing.unchecked.is_empty(), "{:?}", listing.unchecked);
    listing
        .branches
        .into_iter()
        .map(|branch| (branch.name, branch.label.name()))
        .collect()
}

fn labels(repo: &Fixture) -> Vec<(String, &'static str)> {
    labels_in(&repo.work)
}

fn expected<'a>(labels: &[(&str, &'a str)]) -> Vec<(String, &'a str)> {
    labels
        .iter()
        .map(|(name, label)| ((*name).to_string(), *label))
        .collect()
}

fn commit_of(repo: &Fixture, name: &str) -> Oid {
    Oid::from_str(&repo.git(&["rev-parse", name])).expect("oid")
}

/// The proof for any ref, without the listing.
fn check(repo: &Fixture, name: &str) -> Option<Proof> {
    let tip = commit_of(repo, name);
    let found = Repo::discover(&repo.work).expect("repo");
    let branches = Branches::read(&found, &[]).expect("branches");
    let mut checker = Checker::new(&found, &branches).expect("checker");
    checker.check(tip).expect("check")
}

fn changed(line: &str, to: &str) -> String {
    BASE.replace(line, to)
}

#[test]
fn squash_is_found_also_when_the_target_changed_the_same_lines_later() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(
        &repo,
        "feat",
        "main",
        &[("f", &changed("c\n", "C\n")), ("g", "g")],
    );
    squash(&repo, "feat");
    let landed = commit_of(&repo, "main");
    on_main(&repo, &[("f", &changed("c\n", "again\n"))]);

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    let proof = check(&repo, "feat").expect("proof");
    assert_eq!((proof.how, proof.commit), (How::Squashed, Some(landed)));
    assert_eq!(proof.target.name, "main");
}

#[test]
fn squash_of_a_branch_that_had_merged_the_target_is_found() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "C\n"))]);
    on_main(&repo, &[("other", "other")]);
    repo.git(&["switch", "-q", "feat"]);
    repo.git(&["merge", "-q", "-m", "catch up", "main"]);
    commit_file(&repo, "g", "g");
    squash(&repo, "feat");
    on_main(&repo, &[("g", "later")]);

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
}

#[test]
fn content_that_is_there_in_other_commits_is_squashed() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "C\n"))]);
    on_main(
        &repo,
        &[("f", &changed("c\n", "C\n").replace("r\n", "R\n"))],
    );

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    let proof = check(&repo, "feat").expect("proof");
    assert_eq!((proof.how, proof.commit), (How::Squashed, None));
}

#[test]
fn rebased_commits_are_merged() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    let first = changed("c\n", "C\n");
    let second = first.replace("m\n", "M\n");
    branch(&repo, "feat", "main", &[("f", &first), ("f", &second)]);
    on_main(&repo, &[("other", "other")]);
    cherry_pick(&repo, "main..feat");
    let landed = commit_of(&repo, "main");
    on_main(
        &repo,
        &[(
            "f",
            &second.replace("c\n", "later\n").replace("C\n", "later\n"),
        )],
    );

    assert_eq!(labels(&repo), expected(&[("feat", "merged")]));
    let proof = check(&repo, "feat").expect("proof");
    assert_eq!((proof.how, proof.commit), (How::Rebased, Some(landed)));
}

#[test]
fn branch_of_which_only_a_part_landed_is_kept() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("g", "g"), ("h", "h")]);
    cherry_pick(&repo, "feat~1");

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
    assert!(check(&repo, "feat").is_none());
}

#[test]
fn any_ref_can_be_checked_also_a_remote_branch() {
    let repo = fixture();
    branch(&repo, "feat", "main", &[("g", "g"), ("h", "h")]);
    repo.git(&["push", "-q", "origin", "feat:elsewhere"]);
    squash(&repo, "feat");

    let proof = check(&repo, "origin/elsewhere").expect("proof");
    assert_eq!(proof.how, How::Squashed);
    assert!(check(&repo, "main").is_none(), "nothing unlanded");
}

#[test]
fn same_change_with_other_indentation_is_kept() {
    let repo = fixture();
    on_main(&repo, &[("f", "if a:\n    b()\nc()\n")]);
    branch(
        &repo,
        "feat",
        "main",
        &[("f", "if a:\n    b()\n    d()\nc()\n")],
    );
    on_main(&repo, &[("f", "if a:\n    b()\nd()\nc()\n")]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn merge_commit_with_a_change_of_its_own_is_kept() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "side", "main", &[("g", "g")]);
    branch(&repo, "feat", "main", &[("h", "h")]);
    repo.git(&["switch", "-q", "feat"]);
    repo.git(&["merge", "-q", "--no-ff", "--no-commit", "side"]);
    write(&repo, "own", "only in the merge");
    repo.git(&["add", "own"]);
    repo.git(&["commit", "-q", "-m", "merge"]);
    repo.git(&["switch", "-q", "main"]);
    cherry_pick(&repo, "feat~1");
    cherry_pick(&repo, "side");
    repo.git(&["branch", "-q", "-D", "side"]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn work_and_its_revert_are_kept() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(
        &repo,
        "feat",
        "main",
        &[("f", &changed("c\n", "C\n")), ("f", BASE)],
    );
    on_main(&repo, &[("other", "other")]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn change_that_the_target_reverted_before_the_branch_started_is_kept() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    on_main(&repo, &[("f", &changed("c\n", "C\n")), ("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "C\n"))]);
    on_main(&repo, &[("other", "other")]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn same_change_in_another_identical_block_is_kept() {
    let block = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let edited = block.replace("four\n", "FOUR\n");
    let between = BASE;
    let both = |first: &str, second: &str| format!("{first}{between}{second}");
    let repo = fixture();
    on_main(&repo, &[("f", &both(block, block))]);
    branch(&repo, "feat", "main", &[("f", &both(&edited, block))]);
    on_main(&repo, &[("f", &both(block, &edited))]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

/// A branch and a target that changed the same line differently. A merge driver that keeps the
/// side of the target would make the work look landed.
fn diverged() -> Fixture {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "mine\n"))]);
    on_main(&repo, &[("f", &changed("c\n", "theirs\n"))]);
    repo.git(&["config", "merge.ours.driver", "true"]);
    repo
}

fn merge_is_clean_here(repo: &Fixture) -> bool {
    let tree = repo.git(&["merge-tree", "--write-tree", "main", "feat"]);
    tree == repo.git(&["rev-parse", "main^{tree}"])
}

#[test]
fn merge_driver_from_a_tracked_attributes_file_changes_nothing() {
    let repo = diverged();
    on_main(&repo, &[(".gitattributes", "f merge=ours\n")]);
    assert!(merge_is_clean_here(&repo), "the driver is not in effect");

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn merge_driver_from_the_attributes_of_the_repo_and_the_user_changes_nothing() {
    let repo = diverged();
    let info = repo.work.join(".git/info");
    std::fs::create_dir_all(&info).expect("folder");
    std::fs::write(info.join("attributes"), "f merge=ours\n").expect("write");
    assert!(merge_is_clean_here(&repo), "the driver is not in effect");
    assert_eq!(labels(&repo), expected(&[("feat", "local")]));

    std::fs::remove_file(info.join("attributes")).expect("remove");
    let own = repo.dir.path().join("attributes");
    std::fs::write(&own, "f merge=union\n").expect("write");
    repo.git(&["config", "core.attributesFile", &own.display().to_string()]);
    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn diff_settings_of_the_user_change_no_label() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    let part = changed("c\n", "C\n");
    branch(
        &repo,
        "squashed",
        "main",
        &[("f", &part), ("f", &part.replace("h\n", "H\n"))],
    );
    branch(&repo, "rebased", "main", &[("g", "g\n"), ("g", "g\nh\n")]);
    branch(&repo, "open", "main", &[("h", "h")]);
    squash(&repo, "squashed");
    cherry_pick(&repo, "main..rebased");
    on_main(&repo, &[("f", &changed("c\n", "later\n")), ("g", "later")]);
    let without = labels(&repo);
    for (key, value) in [
        ("diff.algorithm", "histogram"),
        ("diff.noprefix", "true"),
        ("diff.context", "0"),
        ("diff.external", "false"),
        ("patchid.stable", "false"),
        ("merge.renames", "false"),
    ] {
        repo.git(&["config", key, value]);
    }

    assert_eq!(labels(&repo), without);
    assert_eq!(
        without,
        expected(&[
            ("open", "local"),
            ("rebased", "merged"),
            ("squashed", "squashed")
        ])
    );
}

/// `lower` and `upper` on top of it, squashed into `main` as one commit, and then changed there
/// where `lower` had changed something: nothing but the stack shows that `lower` landed.
fn squashed_stack(upper: &[(&str, &str)]) -> Fixture {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "lower", "main", &[("f", &changed("c\n", "C\n"))]);
    branch(&repo, "upper", "lower", upper);
    squash(&repo, "upper");
    on_main(&repo, &[("f", &changed("c\n", "later\n"))]);
    repo
}

#[test]
fn lower_branch_of_a_squashed_stack_is_stacked() {
    let repo = squashed_stack(&[("g", "g")]);

    assert_eq!(
        labels(&repo),
        expected(&[("lower", "stacked"), ("upper", "squashed")])
    );
}

#[test]
fn lower_branch_whose_work_the_upper_one_reverted_is_kept() {
    let repo = squashed_stack(&[("f", BASE), ("g", "g")]);

    assert_eq!(
        labels(&repo),
        expected(&[("lower", "local"), ("upper", "squashed")])
    );
}

#[test]
fn change_of_a_mode_or_of_bytes_is_compared_too() {
    use std::os::unix::fs::PermissionsExt;
    let repo = fixture();
    on_main(&repo, &[("f", BASE), ("bin", "\0\u{1}")]);
    repo.git(&["switch", "-q", "-c", "mode", "main"]);
    std::fs::set_permissions(repo.work.join("f"), std::fs::Permissions::from_mode(0o755))
        .expect("chmod");
    repo.git(&["commit", "-q", "-a", "-m", "mode"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "main"]);
    branch(&repo, "bytes", "main", &[("bin", "\0\u{2}")]);
    on_main(&repo, &[("bin", "\0\u{3}")]);

    assert_eq!(
        labels(&repo),
        expected(&[("bytes", "local"), ("mode", "local")])
    );
    squash(&repo, "mode");
    assert_eq!(
        labels(&repo),
        expected(&[("bytes", "local"), ("mode", "squashed")])
    );
}

#[test]
fn checks_work_in_a_worktree_and_with_borrowed_objects_in_odd_folders() {
    let repo = fixture();
    branch(&repo, "feat", "main", &[("g", "g"), ("h", "h")]);
    squash(&repo, "feat");
    on_main(&repo, &[("g", "later")]);
    let squashed = expected(&[("feat", "squashed")]);

    let odd = repo.dir.path().join("a:b \"c\"\\d\ne ü");
    std::fs::rename(&repo.work, &odd).expect("rename");
    assert_eq!(labels_in(&odd), squashed);
    std::fs::rename(&odd, &repo.work).expect("rename");

    let tree = repo.dir.path().join("tree");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        &tree.display().to_string(),
    ]);
    assert_eq!(labels_in(&tree), squashed);

    // The objects of this clone are those of `work`, which it names as an alternate.
    let root = repo.dir.path();
    repo.git_in(
        root,
        &["clone", "-q", "--shared", "--no-checkout", "work", "a:b"],
    );
    let shared = root.join("a:b");
    repo.git_in(&shared, &["remote", "set-url", "origin", "../remote.git"]);
    repo.git_in(&shared, &["fetch", "-q"]);
    repo.git_in(
        &shared,
        &["branch", "-q", "feat", &repo.git(&["rev-parse", "feat"])],
    );
    assert_eq!(labels_in(&shared), squashed);
}

#[test]
fn checks_add_no_object_to_the_repository() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "C\n"))]);
    on_main(&repo, &[("f", &changed("r\n", "R\n"))]);
    let before = repo.git(&["count-objects", "-v"]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
    assert_eq!(repo.git(&["count-objects", "-v"]), before);
}

#[test]
fn check_that_fails_is_told_and_keeps_the_label() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("f", &changed("c\n", "C\n"))]);
    on_main(&repo, &[("other", "other")]);
    // The content that the branch added is lost, so its diff cannot be made.
    remove_object(&repo, "feat:f");

    let listing = listing(&repo.work);

    assert_eq!(listing.branches[0].label.name(), "local");
    assert!(listing.branches[0].proof.is_none());
    assert_eq!(listing.unchecked.len(), 1);
    assert_eq!(listing.unchecked[0].name, "feat");
}

/// `release/1` on the remote, from where `main` is now.
fn release(repo: &Fixture) {
    repo.git(&["push", "-q", "origin", "main:refs/heads/release/1"]);
}

#[test]
fn work_that_the_target_reverted_after_it_landed_is_still_finished() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("g", "g"), ("h", "h")]);
    squash(&repo, "feat");
    repo.git(&["revert", "--no-edit", "HEAD"]);
    repo.git(&["push", "-q", "origin", "main"]);

    // The commit of the target has the work, as with a reverted merge commit.
    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
}

#[test]
fn empty_commit_has_no_patch_id_so_the_branch_is_not_merged() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "feat", "main", &[("g", "g"), ("h", "h")]);
    repo.git(&["switch", "-q", "feat"]);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "note"]);
    repo.git(&["switch", "-q", "main"]);
    cherry_pick(&repo, "feat~2^..feat~1");
    on_main(&repo, &[("g", "later")]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn commit_that_differs_only_in_whitespace_is_no_match() {
    let repo = fixture();
    on_main(&repo, &[("f", "if a:\n    b()\n"), ("g", "g\n")]);
    branch(
        &repo,
        "feat",
        "main",
        &[("g", "one\n"), ("f", "if a:\n    b()\n    c()\n")],
    );
    on_main(
        &repo,
        &[
            ("f", "if a:\n    b()\nc()\n"),
            ("f", "if a:\n    b()\n    c()\n"),
        ],
    );
    cherry_pick(&repo, "feat~2..feat~1");

    // The content is there, but not commit by commit.
    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    let proof = check(&repo, "feat").expect("proof");
    assert_eq!(proof.commit, None);
}

#[test]
fn whole_change_in_another_identical_block_is_kept() {
    let block = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let first = block.replace("four\n", "FOUR\n");
    let both = first.replace("five\n", "FIVE\n");
    // The same lines follow both blocks, so that the diffs have the same context.
    let file = |top: &str, bottom: &str| format!("{top}{BASE}{bottom}{BASE}");
    let repo = fixture();
    on_main(&repo, &[("f", &file(block, block))]);
    branch(
        &repo,
        "feat",
        "main",
        &[("f", &file(&first, block)), ("f", &file(&both, block))],
    );
    on_main(&repo, &[("f", &file(block, &both))]);

    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn deleted_file_is_found_and_a_conflict_over_it_is_no_proof() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE), ("old", "old")]);
    repo.git(&["switch", "-q", "-c", "feat", "main"]);
    repo.git(&["rm", "-q", "old"]);
    repo.git(&["commit", "-q", "-m", "remove"]);
    // The merge of this conflicts, and keeps the file as the target has it.
    on_main(&repo, &[("old", "changed")]);
    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
    repo.git(&["switch", "-q", "feat"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "main"]);

    repo.git(&["reset", "-q", "--hard", "HEAD~1"]);
    repo.git(&["push", "-q", "--force", "origin", "main"]);
    squash(&repo, "feat");
    on_main(&repo, &[("old", "back")]);
    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
}

#[test]
fn binary_change_that_was_squashed_is_found_after_the_target_moved_on() {
    let repo = fixture();
    on_main(&repo, &[("bin", "\0\u{1}")]);
    branch(
        &repo,
        "feat",
        "main",
        &[("bin", "\0\u{2}"), ("bin", "\0\u{3}")],
    );
    squash(&repo, "feat");
    on_main(&repo, &[("bin", "\0\u{4}")]);

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
}

#[test]
fn branch_without_a_common_history_is_kept() {
    let repo = fixture();
    repo.git(&["switch", "-q", "--orphan", "alone"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "main"]);

    assert_eq!(labels(&repo), expected(&[("alone", "local")]));
}

/// `feat` and `main` have each merged the same two commits, so they have two merge bases. The
/// work of `feat` on top is in `main` together with one of those two commits, whichever is taken
/// as the base.
fn two_merge_bases() -> Fixture {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "x", "main", &[("x", "x")]);
    branch(&repo, "y", "main", &[("y", "y")]);
    repo.git(&["switch", "-q", "-c", "feat", "x"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "y", "y"]);
    commit_file(&repo, "z", "z");
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "x", "x"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "y", "y"]);
    for side in ["x", "y"] {
        repo.git(&["rm", "-q", side]);
        repo.git(&["commit", "-q", "-m", "without"]);
        write(&repo, side, side);
        write(&repo, "z", "z");
        repo.git(&["add", side, "z"]);
        repo.git(&["commit", "-q", "-m", "with z"]);
        repo.git(&["rm", "-q", "z"]);
        repo.git(&["commit", "-q", "-m", "without z"]);
    }
    commit_file(&repo, "z", "z");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["branch", "-q", "-D", "x", "y"]);
    repo
}

#[test]
fn with_two_merge_bases_only_the_merge_counts() {
    let repo = two_merge_bases();
    assert_eq!(
        repo.git(&["merge-base", "--all", "main", "feat"])
            .lines()
            .count(),
        2
    );
    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    assert_eq!(check(&repo, "feat").expect("proof").commit, None);

    // The whole change from either base is one commit of the target, which must not be used.
    on_main(&repo, &[("z", "later")]);
    assert_eq!(labels(&repo), expected(&[("feat", "local")]));
}

#[test]
fn every_target_is_asked() {
    let repo = fixture();
    release(&repo);
    on_main(&repo, &[("other", "other")]);
    branch(&repo, "feat", "main~1", &[("g", "g"), ("h", "h")]);
    repo.git(&["switch", "-q", "-c", "rel", "origin/release/1"]);
    repo.git(&["merge", "-q", "--squash", "feat"]);
    repo.git(&["commit", "-q", "-m", "squashed"]);
    repo.git(&["push", "-q", "origin", "rel:release/1"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["branch", "-q", "-D", "rel"]);

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    assert_eq!(
        check(&repo, "feat").expect("proof").target.name,
        "release/1"
    );

    // A check that fails for one target does not take away the proof of another.
    remove_object(&repo, "origin/main:other");
    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    // It does fail for `main`: without a proof from another target, that is told.
    branch(&repo, "open", "main~1", &[("i", "i")]);
    let found = Repo::discover(&repo.work).expect("repo");
    let branches = Branches::read(&found, &[]).expect("branches");
    let mut checker = Checker::new(&found, &branches).expect("checker");
    assert!(checker.check(commit_of(&repo, "open")).is_err());
}

fn remove_object(repo: &Fixture, name: &str) {
    let object = repo.git(&["rev-parse", name]);
    let (folder, file) = object.split_at(2);
    std::fs::remove_file(repo.work.join(".git/objects").join(folder).join(file)).expect("remove");
}

#[test]
fn only_a_squashed_branch_above_makes_a_stack() {
    let repo = squashed_stack(&[("g", "g")]);
    branch(&repo, "beside", "lower~1", &[("f", &changed("c\n", "C\n"))]);
    // With the message of `lower`, made within the same second, it would be the same commit.
    repo.git(&["switch", "-q", "beside"]);
    repo.git(&["commit", "-q", "--amend", "-m", "beside"]);
    commit_file(&repo, "i", "i");
    repo.git(&["switch", "-q", "main"]);
    let found = Repo::discover(&repo.work).expect("repo");
    let branches = Branches::read(&found, &[]).expect("branches");
    let mut checker = Checker::new(&found, &branches).expect("checker");
    let lower = commit_of(&repo, "lower");
    let upper = commit_of(&repo, "upper");
    let proof = checker.check(upper).expect("check").expect("proof");

    let stacked = |checker: &mut Checker<'_>, tip, proof: &Proof| {
        let uppers = [(upper, proof.clone())];
        checker
            .stacked(tip, &uppers)
            .expect("stacked")
            .map(|p| p.how)
    };
    assert_eq!(stacked(&mut checker, lower, &proof), Some(How::Stacked));
    let rebased = Proof {
        how: How::Rebased,
        ..proof.clone()
    };
    assert_eq!(stacked(&mut checker, lower, &rebased), None);
    // Same content where it changed something, but not below the squashed branch.
    let beside = commit_of(&repo, "beside~1");
    assert_ne!(beside, lower);
    assert_eq!(stacked(&mut checker, beside, &proof), None);
}

#[test]
fn lower_branch_without_a_change_is_not_stacked() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    branch(&repo, "lower", "main", &[("g", "g")]);
    repo.git(&["switch", "-q", "lower"]);
    repo.git(&["revert", "--no-edit", "HEAD"]);
    repo.git(&["switch", "-q", "main"]);
    branch(&repo, "upper", "lower", &[("h", "h"), ("i", "i")]);
    squash(&repo, "upper");

    assert_eq!(
        labels(&repo),
        expected(&[("lower", "local"), ("upper", "squashed")])
    );
}

#[test]
fn lower_branch_whose_mode_change_the_upper_one_took_back_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    let commit_mode = |mode| {
        std::fs::set_permissions(repo.work.join("f"), std::fs::Permissions::from_mode(mode))
            .expect("chmod");
        repo.git(&["commit", "-q", "-a", "-m", "mode"]);
    };
    repo.git(&["switch", "-q", "-c", "lower", "main"]);
    commit_mode(0o755);
    repo.git(&["switch", "-q", "-c", "upper"]);
    commit_mode(0o644);
    commit_file(&repo, "g", "g");
    squash(&repo, "upper");

    assert_eq!(
        labels(&repo),
        expected(&[("lower", "local"), ("upper", "squashed")])
    );
}

#[test]
fn partial_clone_is_told_and_nothing_is_fetched_for_it() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    repo.git_in(&repo.remote, &["config", "uploadpack.allowFilter", "true"]);
    let root = repo.dir.path();
    let url = format!("file://{}", repo.remote.display());
    repo.git_in(
        root,
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &url,
            "partial",
        ],
    );
    on_main(&repo, &[("other", "other")]);
    let partial = root.join("partial");
    repo.git_in(&partial, &["fetch", "-q"]);
    repo.git_in(&partial, &["switch", "-q", "-c", "feat", "origin/main~1"]);
    std::fs::write(partial.join("g"), "g").expect("write");
    repo.git_in(&partial, &["add", "g"]);
    repo.git_in(&partial, &["commit", "-q", "-m", "g"]);
    let before = repo.git_in(&partial, &["count-objects", "-v"]);

    let listing = listing(&partial);

    assert_eq!(listing.branches[0].label.name(), "local");
    assert_eq!(listing.unchecked.len(), 1, "{:?}", listing.unchecked);
    assert_eq!(repo.git_in(&partial, &["count-objects", "-v"]), before);
}

/// `name` with two commits, pushed with itself as the upstream.
fn pushed(repo: &Fixture, name: &str, files: [&str; 2]) {
    branch(repo, name, "main", &files.map(|file| (file, file)));
    repo.git(&["push", "-q", "-u", "origin", name]);
}

#[test]
fn pushed_branch_that_landed_is_finished_whether_its_upstream_stayed_or_not() {
    let repo = fixture();
    pushed(&repo, "deleted", ["a", "b"]);
    pushed(&repo, "stayed", ["c", "d"]);
    pushed(&repo, "partly", ["e", "f"]);
    squash(&repo, "deleted");
    squash(&repo, "stayed");
    cherry_pick(&repo, "partly~2..partly~1");
    repo.delete_on_remote("deleted");
    repo.delete_on_remote("partly");
    repo.git(&["fetch", "-q", "--prune"]);

    assert_eq!(
        labels(&repo),
        expected(&[
            ("deleted", "squashed"),
            ("partly", "gone"),
            ("stayed", "squashed")
        ])
    );
}

#[test]
fn branch_without_a_common_history_below_a_squashed_one_is_not_stacked() {
    let repo = fixture();
    on_main(&repo, &[("f", BASE)]);
    repo.git(&["switch", "-q", "--orphan", "alone"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "-c", "upper", "main"]);
    repo.git(&[
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "alone",
        "alone",
    ]);
    repo.git(&["rm", "-q", "g"]);
    repo.git(&["commit", "-q", "-m", "without"]);
    commit_file(&repo, "h", "h");
    squash(&repo, "upper");

    assert_eq!(
        labels(&repo),
        expected(&[("alone", "local"), ("upper", "squashed")])
    );
}

#[test]
fn branch_without_a_change_from_one_of_two_merge_bases_is_kept() {
    let repo = two_merge_bases();
    for side in ["x", "y"] {
        // The tree of one base: the merge without the file of the other side.
        repo.git(&["switch", "-q", "-c", &format!("only-{side}"), "feat~1"]);
        let other = if side == "x" { "y" } else { "x" };
        repo.git(&["rm", "-q", other]);
        repo.git(&["commit", "-q", "-m", "back"]);
    }
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["rm", "-q", "x", "y"]);
    repo.git(&["commit", "-q", "-m", "neither"]);
    repo.git(&["push", "-q", "origin", "main"]);

    assert!(check(&repo, "only-x").is_none());
    assert!(check(&repo, "only-y").is_none());
}

#[test]
fn stack_is_compared_from_each_merge_base() {
    let repo = two_merge_bases();
    // Each upper branch takes back a file that only one of the two bases shows as changed.
    for side in ["x", "y"] {
        let upper = format!("upper-{side}");
        repo.git(&["switch", "-q", "-c", &upper, "feat"]);
        repo.git(&["rm", "-q", side]);
        repo.git(&["commit", "-q", "-m", "without"]);
    }
    repo.git(&["switch", "-q", "main"]);
    let found = Repo::discover(&repo.work).expect("repo");
    let branches = Branches::read(&found, &[]).expect("branches");
    let mut checker = Checker::new(&found, &branches).expect("checker");
    let lower = commit_of(&repo, "feat");

    for side in ["x", "y"] {
        let upper = commit_of(&repo, &format!("upper-{side}"));
        // As if it had been squashed: only the comparison of the two is asked for here.
        let proof = Proof {
            how: How::Squashed,
            target: branches.targets[0].clone(),
            commit: None,
        };
        let found = checker.stacked(lower, &[(upper, proof)]).expect("stacked");
        assert!(found.is_none(), "{side}");
    }
}

#[test]
fn later_commit_with_the_same_patch_id_is_also_tried() {
    let block = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let new = block.replace("four\n", "FOUR\n");
    let file = |top: &str, bottom: &str| format!("{top}{BASE}{bottom}{BASE}");
    let repo = fixture();
    on_main(&repo, &[("f", &file(block, block))]);
    branch(&repo, "feat", "main", &[("f", &file(&new, block))]);
    // First in the other block, then where the branch changed it.
    on_main(
        &repo,
        &[("f", &file(block, &new)), ("f", &file(&new, &new))],
    );

    assert_eq!(labels(&repo), expected(&[("feat", "merged")]));
    let proof = check(&repo, "feat").expect("proof");
    assert_eq!(proof.commit, Some(commit_of(&repo, "main")));
}

#[test]
fn match_in_a_history_that_has_nothing_in_common_is_passed_over() {
    let repo = fixture();
    repo.git(&["switch", "-q", "--orphan", "alone"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "main"]);
    branch(&repo, "feat", "main", &[("g", "g")]);
    repo.git(&[
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "alone",
        "alone",
    ]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["branch", "-q", "-D", "alone"]);

    assert_eq!(labels(&repo), expected(&[("feat", "squashed")]));
    assert_eq!(check(&repo, "feat").expect("proof").commit, None);
}

#[test]
fn branch_that_a_stack_proves_after_a_failed_check_is_not_unchecked() {
    let repo = fixture();
    on_main(&repo, &[("f", "one\n")]);
    branch(
        &repo,
        "lower",
        "main",
        &[("f", "between\n"), ("f", "two\n")],
    );
    branch(&repo, "side", "main", &[("g", "g")]);
    // With a merge commit, `upper` is not compared commit by commit, which would fail too.
    repo.git(&["switch", "-q", "-c", "upper", "lower"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "side", "side"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["branch", "-q", "-D", "side"]);
    squash(&repo, "upper");
    on_main(&repo, &[("f", "three\n")]);
    remove_object(&repo, "lower~1:f");

    assert_eq!(
        labels(&repo),
        expected(&[("lower", "stacked"), ("upper", "squashed")])
    );
}
