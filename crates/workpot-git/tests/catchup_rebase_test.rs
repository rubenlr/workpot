//! `catchup --rebase`: what is replayed, what is left out, what is pushed, and that nothing is
//! lost on the way.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    Outcome, Plan, Push, Pushed, Request, Restored, Runner, Session, Skip, Why, execute,
};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

#[derive(Clone, Copy, Default)]
struct How {
    push: bool,
    lease: bool,
}

const PUSH: How = How {
    push: true,
    lease: false,
};
const LEASE: How = How {
    push: true,
    lease: true,
};

fn planned(fixture: &Fixture, how: How) -> (Repo, Plan) {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let patience = Patience {
        limit: Duration::from_secs(60),
        wanted: &|| true,
    };
    let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push: how.push,
        fetched: true,
        unfetched: &unfetched,
    };
    let plan = session
        .plan_rebase(&repo, &branches, &request, how.lease)
        .expect("plan");
    (repo, plan)
}

fn run_stopping(repo: &Repo, plan: &Plan, stop: &dyn Fn() -> bool) -> Outcome {
    let mut show = |_: &str| {};
    let mut runner = Runner {
        at_terminal: false,
        stop,
        show: &mut show,
    };
    execute(repo, plan, &mut runner)
}

fn catchup(fixture: &Fixture, how: How) -> (Plan, Outcome) {
    let (repo, plan) = planned(fixture, how);
    let outcome = run_stopping(&repo, &plan, &|| false);
    (plan, outcome)
}

fn rev(fixture: &Fixture, name: &str) -> String {
    fixture.git(&["rev-parse", name])
}

fn on_remote(fixture: &Fixture, name: &str) -> String {
    fixture.git_in(&fixture.remote, &["rev-parse", name])
}

/// The subjects of `range`, newest first.
fn subjects(fixture: &Fixture, range: &str) -> Vec<String> {
    fixture
        .git(&["log", "--format=%s", range])
        .lines()
        .map(str::to_string)
        .collect()
}

fn write(fixture: &Fixture, file: &str, text: &str) {
    let path = fixture.work.join(file);
    fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    fs::write(path, text).expect("write");
}

fn read(fixture: &Fixture, file: &str) -> String {
    fs::read_to_string(fixture.work.join(file)).expect("read")
}

fn commit_text(fixture: &Fixture, file: &str, text: &str, message: &str) {
    write(fixture, file, text);
    fixture.git(&["add", "-f", "--", file]);
    fixture.git(&["commit", "-q", "-m", message]);
}

/// A clone of the remote where somebody else works, on `branch`.
fn elsewhere(fixture: &Fixture, branch: &str, change: impl FnOnce(&dyn Fn(&[&str]) -> String)) {
    let root = fixture.dir.path();
    let other = root.join("other");
    if other.exists() {
        fs::remove_dir_all(&other).expect("remove");
    }
    fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    fixture.git_in(&other, &["switch", "-q", branch]);
    change(&|args| fixture.git_in(&other, args));
}

fn main_moves(fixture: &Fixture, file: &str, text: &str) {
    elsewhere(fixture, "main", |git| {
        let path = fixture.dir.path().join("other").join(file);
        fs::write(path, text).expect("write");
        git(&["add", "-f", "--", file]);
        git(&["commit", "-q", "-m", file]);
        git(&["push", "-q", "origin", "main"]);
    });
}

/// The host squashes `branch` into `main` and deletes it.
fn squash_on_host(fixture: &Fixture, branch: &str) {
    elsewhere(fixture, "main", |git| {
        git(&["merge", "-q", "--squash", &format!("origin/{branch}")]);
        git(&["commit", "-q", "-m", "squashed"]);
        git(&["push", "-q", "origin", "main"]);
        git(&["push", "-q", "origin", &format!(":{branch}")]);
    });
}

/// The current branch `feat`, created from `main`, with one commit, pushed.
fn feature() -> Fixture {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    fixture.commit("mine");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);
    fixture
}

/// `parent` with two commits, and the current branch `child` on it with one, both pushed.
fn stack() -> Fixture {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    fixture.commit("p1");
    fixture.commit("p2");
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "child"]);
    fixture.commit("c1");
    fixture.git(&["push", "-q", "-u", "origin", "child"]);
    fixture
}

fn hook(fixture: &Fixture, name: &str, body: &str) {
    let path = fixture.work.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().expect("folder")).expect("hooks");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn done(outcome: &Outcome) -> &Pushed {
    match outcome {
        Outcome::Done { pushed, .. } => pushed,
        Outcome::Failed(failure) => panic!("{failure:?}"),
        Outcome::Stale(why) => panic!("{why}"),
    }
}

/// The branch is where it was, and nothing is left of a rebase.
fn assert_untouched(fixture: &Fixture, branch: &str, start: &str) {
    assert_eq!(rev(fixture, "HEAD"), start);
    assert_eq!(
        fixture.git(&["symbolic-ref", "HEAD"]),
        format!("refs/heads/{branch}")
    );
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert!(!fixture.work.join(".git/rebase-merge").exists());
}

fn assert_failed_and_back(fixture: &Fixture, outcome: &Outcome, start: &str) -> String {
    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        failure.restored,
        Restored::AtStart {
            changed: Vec::new()
        },
        "{failure:?}"
    );
    assert_untouched(fixture, "feat", start);
    failure.why.clone()
}

fn skipped(fixture: &Fixture, how: How) -> Skip {
    let start = rev(fixture, "HEAD");
    let remote = fixture.git_in(&fixture.remote, &["for-each-ref"]);
    let (plan, outcome) = catchup(fixture, how);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(rev(fixture, "HEAD"), start);
    assert_eq!(fixture.git_in(&fixture.remote, &["for-each-ref"]), remote);
    plan.skip.expect("skipped")
}

fn left(plan: &Plan) -> Vec<(&str, Why)> {
    plan.left_out
        .iter()
        .map(|out| (out.subject.as_str(), out.why))
        .collect()
}

#[test]
fn a_branch_is_rebased_onto_its_base_with_its_author_and_message() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let before = fixture.git(&["log", "-1", "--format=%an %ae %ad %B"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(rev(&fixture, "HEAD^"), rev(&fixture, "origin/main"));
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%an %ae %ad %B"]),
        before
    );
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_branch_without_commits_of_its_own_is_fast_forwarded() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    main_moves(&fixture, "theirs", "x");

    let (plan, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    assert!(plan.steps[0].fast_forward);
    assert_eq!(rev(&fixture, "HEAD"), rev(&fixture, "origin/main"));
}

#[test]
fn commits_that_were_moved_from_a_local_main_are_all_there() {
    let fixture = fixture();
    fixture.commit("first");
    fixture.commit("second");
    fixture.git(&["switch", "-q", "-c", "feat"]);
    fixture.git(&["branch", "-q", "-f", "main", "origin/main"]);
    main_moves(&fixture, "theirs", "x");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["second", "first"]);
}

#[test]
fn after_a_squashed_parent_only_the_own_commits_are_replayed() {
    let fixture = stack();
    fixture.git(&["branch", "-q", "-D", "parent"]);
    // The fetch of the run prunes the only ref of the parent.
    squash_on_host(&fixture, "parent");

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(plan.skip, None);
    assert_eq!(left(&plan), [("p1", Why::Finished), ("p2", Why::Finished)]);
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["c1"]);
    assert_eq!(on_remote(&fixture, "child"), rev(&fixture, "HEAD"));
}

#[test]
fn an_explicit_base_below_a_parent_that_landed_does_not_bring_it_back() {
    let fixture = stack();
    fixture.git(&["branch", "-q", "-D", "parent"]);
    squash_on_host(&fixture, "parent");
    fixture.git(&["config", "branch.child.base", "origin/main"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    assert_eq!(left(&plan), [("p1", Why::Finished), ("p2", Why::Finished)]);
    done(&outcome);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["c1"]);
}

#[test]
fn commits_of_an_open_parent_below_an_explicit_base_are_not_replayed_on_a_guess() {
    let fixture = stack();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["config", "branch.child.base", "origin/main"]);

    let Skip::Uncertain { commits, command } = skipped(&fixture, How::default()) else {
        panic!("not uncertain");
    };

    let named: Vec<&str> = commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(named, ["p1", "p2"]);
    assert!(
        command.starts_with("git rebase --onto 'origin/main' "),
        "{command}"
    );
}

#[test]
fn a_parent_that_was_amended_is_not_replayed() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "parent"]);
    write(&fixture, "p2", "better");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "p2 better"]);
    fixture.git(&["switch", "-q", "child"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    assert_eq!(left(&plan), [("p2", Why::Rewritten)]);
    done(&outcome);
    assert_eq!(subjects(&fixture, "parent..HEAD"), ["c1"]);
}

#[test]
fn a_branch_from_a_clone_is_skipped_and_one_rebase_by_hand_settles_it() {
    let fixture = feature();
    fixture.git(&["switch", "-q", "main"]);
    fixture.git(&["branch", "-q", "-D", "feat"]);
    fixture.git(&["switch", "-q", "feat"]);
    // A tag of the same name must not make the command name anything but the branch.
    fixture.git(&["tag", "feat", "main"]);
    main_moves(&fixture, "theirs", "x");

    let Skip::Uncertain { command, .. } = skipped(&fixture, How::default()) else {
        panic!("not uncertain");
    };

    let args: Vec<&str> = command
        .split(' ')
        .skip(1)
        .map(|arg| arg.trim_matches('\''))
        .collect();
    fixture.git(&args);
    assert_eq!(fixture.git(&["branch", "--show-current"]), "feat");
    main_moves(&fixture, "more", "y");
    let (plan, outcome) = catchup(&fixture, How::default());
    assert_eq!(plan.skip, None);
    done(&outcome);
}

#[test]
fn a_second_run_after_a_rebase_that_was_not_pushed_duplicates_nothing() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    done(&catchup(&fixture, How::default()).1);
    main_moves(&fixture, "more", "y");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["mine"]);

    // And the push that follows needs the lease.
    assert_eq!(
        skipped(&fixture, PUSH),
        Skip::NeedsLease {
            upstream: "origin/feat".to_string()
        }
    );
    let (plan, outcome) = catchup(&fixture, LEASE);
    assert_eq!(
        plan.push,
        Push::Lease {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(on_remote(&fixture, "feat"), rev(&fixture, "HEAD"));
}

#[test]
fn a_push_without_the_lease_changes_nothing_when_it_would_rewrite() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");

    assert!(matches!(skipped(&fixture, PUSH), Skip::NeedsLease { .. }));
}

#[test]
fn an_amend_is_not_forced() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(
        plan.push,
        Push::NotRewritten {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
}

#[test]
fn a_commit_that_was_removed_from_the_remote_is_not_brought_back_by_a_copy() {
    let fixture = feature();
    fixture.commit("second");
    fixture.git(&["push", "-q", "origin", "feat"]);
    main_moves(&fixture, "theirs", "x");
    done(&catchup(&fixture, How::default()).1);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD^"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    let kept = on_remote(&fixture, "feat");

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(
        plan.push,
        Push::TakenOff {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), kept);
}

#[test]
fn an_amended_copy_of_a_removed_commit_is_not_pushed_when_the_base_is_there() {
    let fixture = feature();
    fixture.commit("second");
    fixture.git(&["push", "-q", "origin", "feat"]);
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD^"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    let kept = on_remote(&fixture, "feat");

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(
        plan.push,
        Push::TakenOff {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), kept);
}

#[test]
fn new_commits_on_the_upstream_are_taken_by_a_rebase_and_pushed_plain() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    commit_text(&fixture, "local", "l", "local");

    let (plan, outcome) = catchup(&fixture, PUSH);

    assert_eq!(plan.skip, None);
    assert_eq!(
        plan.push,
        Push::To {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["local", "theirs", "mine"]
    );
}

#[test]
fn an_update_and_a_move_onto_the_base_are_both_rebases() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    commit_text(&fixture, "local", "l", "local");
    main_moves(&fixture, "base", "b");

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(plan.skip, None);
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["local", "theirs", "mine"]
    );
    assert_eq!(rev(&fixture, "HEAD~3"), rev(&fixture, "origin/main"));
    assert_eq!(on_remote(&fixture, "feat"), rev(&fixture, "HEAD"));
}

#[test]
fn a_commit_that_differs_only_in_indentation_is_a_conflict_and_is_not_dropped() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    commit_text(&fixture, "code", "one\n", "add");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);
    elsewhere(&fixture, "feat", |git| {
        fs::write(fixture.dir.path().join("other/code"), "    two\n").expect("write");
        git(&["commit", "-q", "-am", "change"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    commit_text(&fixture, "code", "\ttwo\n", "change");
    let start = rev(&fixture, "HEAD");

    let (_, outcome) = catchup(&fixture, How::default());

    let why = assert_failed_and_back(&fixture, &outcome, &start);
    assert!(why.contains("conflicts:\n    code"), "{why}");
}

#[test]
fn a_commit_that_the_base_has_exactly_is_dropped_and_said_so() {
    let fixture = feature();
    commit_text(&fixture, "same", "s", "same here");
    main_moves(&fixture, "same", "s");

    let (plan, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    let emptied: Vec<_> = plan
        .emptied()
        .into_iter()
        .map(|o| (o.subject, o.why))
        .collect();
    assert_eq!(emptied, [("same here".to_string(), Why::Empty)]);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["mine"]);
}

#[test]
fn an_empty_commit_of_the_user_stays() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--allow-empty", "-m", "on purpose"]);
    main_moves(&fixture, "theirs", "x");

    done(&catchup(&fixture, How::default()).1);

    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["on purpose", "mine"]
    );
}

#[test]
fn a_merge_of_main_into_the_remote_branch_is_not_flattened() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    elsewhere(&fixture, "feat", |git| {
        git(&["merge", "-q", "--no-edit", "origin/main"]);
        git(&["push", "-q", "origin", "feat"]);
    });

    assert!(matches!(skipped(&fixture, How::default()), Skip::Merges(_)));

    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push: false,
        fetched: true,
        unfetched: &[],
    };
    let plan = session.plan(&repo, &branches, &request).expect("plan");
    done(&run_stopping(&repo, &plan, &|| false));
    assert_eq!(rev(&fixture, "HEAD"), on_remote(&fixture, "feat"));
}

#[test]
fn update_refs_of_the_config_moves_no_other_branch() {
    let fixture = feature();
    fixture.git(&["branch", "-q", "also"]);
    fixture.commit("second");
    let also = rev(&fixture, "also");
    main_moves(&fixture, "theirs", "x");
    for (key, value) in [
        ("rebase.updateRefs", "true"),
        ("rebase.autoStash", "true"),
        ("rebase.autoSquash", "true"),
        ("rebase.backend", "apply"),
        ("rebase.forkPoint", "true"),
        ("rebase.rebaseMerges", "true"),
        ("commit.cleanup", "strip"),
        ("sequence.editor", "false"),
        ("core.editor", "false"),
    ] {
        fixture.git(&["config", key, value]);
    }

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(rev(&fixture, "also"), also);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["second", "mine"]);
}

#[test]
fn a_conflict_takes_the_branch_back_also_after_the_update() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    commit_text(&fixture, "local", "l", "local");
    main_moves(&fixture, "mine", "conflicting");
    let start = rev(&fixture, "HEAD");

    let (_, outcome) = catchup(&fixture, LEASE);

    let why = assert_failed_and_back(&fixture, &outcome, &start);
    assert!(why.contains("conflicts:\n    mine"), "{why}");
    assert_eq!(subjects(&fixture, "origin/main..HEAD")[0], "local");
}

#[test]
fn a_hook_that_changes_the_messages_is_undone() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    hook(&fixture, "prepare-commit-msg", "echo added >> \"$1\"");

    let (_, outcome) = catchup(&fixture, How::default());

    let why = assert_failed_and_back(&fixture, &outcome, &start);
    assert!(why.contains("did not keep"), "{why}");
}

#[test]
fn hooks_that_fail_leave_the_branch_at_its_start() {
    for name in ["pre-rebase", "prepare-commit-msg"] {
        let fixture = feature();
        fixture.commit("second");
        main_moves(&fixture, "theirs", "x");
        let start = rev(&fixture, "HEAD");
        hook(&fixture, name, "exit 1");

        let (_, outcome) = catchup(&fixture, How::default());

        assert_failed_and_back(&fixture, &outcome, &start);
    }
}

#[test]
fn a_hook_that_commits_after_the_rebase_keeps_its_commit() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    hook(
        &fixture,
        "post-rewrite",
        "git commit -q --allow-empty -m hooked",
    );

    let (_, outcome) = catchup(&fixture, How::default());

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(failure.restored, Restored::Left { .. }),
        "{failure:?}"
    );
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["hooked", "mine"]);
}

#[test]
fn a_wish_to_stop_after_the_rebase_takes_the_branch_back() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    let (repo, plan) = planned(&fixture, How::default());
    let asked = std::cell::Cell::new(0);

    let outcome = run_stopping(&repo, &plan, &|| {
        asked.set(asked.get() + 1);
        asked.get() > 1
    });

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_merge_driver_that_drops_a_change_of_a_replayed_commit_is_undone() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    commit_text(&fixture, "list", "mine\n", "own list");
    main_moves(&fixture, "list", "theirs\n");
    fixture.git(&["config", "merge.drop.driver", "true"]);
    write(&fixture, ".git/info/attributes", "list merge=drop\n");
    let start = rev(&fixture, "HEAD");

    let (_, outcome) = catchup(&fixture, How::default());

    assert_failed_and_back(&fixture, &outcome, &start);
    assert_eq!(read(&fixture, "list"), "mine\n");
}

#[test]
fn an_ignored_file_that_only_a_replayed_commit_brings_stays() {
    let fixture = feature();
    commit_text(&fixture, "secret", "tracked for a while", "add");
    fixture.git(&["rm", "-q", "secret"]);
    fixture.git(&["commit", "-q", "-m", "remove"]);
    write(&fixture, ".git/info/exclude", "secret\n");
    write(&fixture, "secret", "for myself");
    main_moves(&fixture, "theirs", "x");

    assert_eq!(
        skipped(&fixture, How::default()),
        Skip::InTheWay(vec!["secret".into()])
    );
    assert_eq!(read(&fixture, "secret"), "for myself");
}

#[test]
fn a_branch_in_another_worktree_too_is_skipped() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["worktree", "add", "-q", "--force", "../second", "feat"]);

    let folder = fixture.dir.path().join("second").canonicalize();
    assert_eq!(
        skipped(&fixture, How::default()),
        Skip::Elsewhere(folder.expect("worktree"))
    );
}

#[test]
fn the_main_worktree_that_has_the_branch_too_is_named_by_its_folder() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["worktree", "add", "-q", "--force", "../second", "feat"]);
    let repo = Repo::discover(&fixture.dir.path().join("second")).expect("repo");
    let session = Session::start(&repo).expect("start");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push: false,
        fetched: false,
        unfetched: &[],
    };

    let plan = session.plan(&repo, &branches, &request).expect("plan");

    let folder = fixture.work.canonicalize().expect("work");
    assert_eq!(plan.skip, Some(Skip::Elsewhere(folder)));
}

#[test]
fn a_branch_with_several_bases_is_skipped() {
    let fixture = feature();
    fixture.branch_with_commit("one");
    fixture.branch_with_commit("two");
    fixture.git(&["switch", "-q", "feat"]);
    fixture.git(&["config", "--add", "branch.feat.base", "one"]);
    fixture.git(&["config", "--add", "branch.feat.base", "two"]);

    assert!(matches!(
        skipped(&fixture, How::default()),
        Skip::SeveralBases(_)
    ));
}

#[test]
fn commits_of_the_remote_parent_that_the_local_one_lacks_are_not_left_out() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    fixture.commit("p1");
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    elsewhere(&fixture, "parent", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "p2"]);
        git(&["push", "-q", "origin", "parent"]);
    });
    fixture.git(&["fetch", "-q"]);
    fixture.git(&["switch", "-q", "-c", "child", "origin/parent"]);
    fixture.commit("c1");
    // The local parent does not have the commit of the remote, which the child has.
    fixture.git(&["switch", "-q", "parent"]);
    fixture.commit("other");
    fixture.git(&["switch", "-q", "child"]);
    fixture.git(&["config", "branch.child.base", "parent"]);
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");

    let (plan, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    assert!(subjects(&fixture, "main..HEAD").contains(&"p2".to_string()));
    assert_eq!(rev(&fixture, "HEAD"), start, "{:?}", plan.skip);
}

#[test]
fn a_branch_rewritten_after_its_push_is_skipped_when_the_remote_moved_too() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });

    assert!(matches!(skipped(&fixture, LEASE), Skip::Rewritten { .. }));
}

#[test]
fn a_signature_that_fails_is_undone() {
    let fixture = feature();
    fixture.commit("second");
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.program", "false"]);

    let (_, outcome) = catchup(&fixture, How::default());

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_linked_worktree_is_rebased_in_the_same_way() {
    let mut fixture = feature();
    fixture.git(&["switch", "-q", "main"]);
    fixture.git(&["worktree", "add", "-q", "../linked", "feat"]);
    main_moves(&fixture, "theirs", "x");
    fixture.work = fixture.dir.path().join("linked");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(rev(&fixture, "HEAD^"), rev(&fixture, "origin/main"));
}

#[test]
fn an_upstream_that_changed_during_the_run_is_not_replaced() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let elsewhere = format!(
        "git --git-dir='{}' update-ref refs/heads/feat refs/heads/main",
        fixture.remote.display()
    );
    hook(&fixture, "post-rewrite", &elsewhere);

    let (_, outcome) = catchup(&fixture, LEASE);

    assert!(matches!(done(&outcome), Pushed::Failed(_)), "{outcome:?}");
    assert_eq!(on_remote(&fixture, "feat"), on_remote(&fixture, "main"));
}

/// A required filter that fails once, when it writes a file that holds `boom`.
fn filter_that_fails_once(fixture: &Fixture) {
    let script = fixture.dir.path().join("smudge");
    let marker = fixture.dir.path().join("failed-once");
    let body = format!(
        "#!/bin/sh\ntext=$(cat)\nif [ \"$text\" = boom ] && [ ! -e '{0}' ]; then : > '{0}'; exit 1; fi\nprintf %s \"$text\"\n",
        marker.display()
    );
    fs::write(&script, body).expect("write");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    let script = script.display().to_string();
    fixture.git(&["config", "filter.boom.smudge", &script]);
    fixture.git(&["config", "filter.boom.clean", "cat"]);
    fixture.git(&["config", "filter.boom.required", "true"]);
    write(fixture, ".git/info/attributes", "z-last filter=boom\n");
}

#[test]
fn files_that_a_failed_checkout_of_a_replayed_commit_leaves_are_named() {
    let fixture = feature();
    write(&fixture, "a-first", "one");
    write(&fixture, "z-last", "boom");
    fixture.git(&["add", "--", "a-first", "z-last"]);
    fixture.git(&["commit", "-q", "-m", "two files"]);
    fixture.git(&["rm", "-q", "a-first"]);
    fixture.git(&["commit", "-q", "-m", "one is enough"]);
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    let (repo, plan) = planned(&fixture, How::default());
    filter_that_fails_once(&fixture);

    let outcome = run_stopping(&repo, &plan, &|| false);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(rev(&fixture, "HEAD"), start);
    assert_eq!(read(&fixture, "a-first"), "one");
    assert_eq!(
        failure.restored,
        Restored::AtStart {
            changed: vec!["a-first".into()]
        },
        "{failure:?}"
    );
}

#[test]
fn each_commit_that_is_left_out_says_which_kind_of_parent_it_belongs_to() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "mid", "main"]);
    fixture.commit("m1");
    fixture.git(&["switch", "-q", "-c", "parent"]);
    fixture.commit("p1");
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "child"]);
    fixture.commit("c1");
    fixture.git(&["switch", "-q", "mid"]);
    write(&fixture, "m1", "better");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "m1 better"]);
    fixture.commit("m2");
    fixture.git(&["switch", "-q", "child"]);
    squash_on_host(&fixture, "parent");
    fixture.git(&["config", "branch.parent.base", "mid"]);
    fixture.git(&["config", "branch.child.base", "parent"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(left(&plan), [("m1", Why::Rewritten), ("p1", Why::Finished)]);
    assert_eq!(subjects(&fixture, "mid..HEAD"), ["c1"]);
}

/// `catchup` without `--rebase`.
fn merging(fixture: &Fixture, push: bool) -> (Plan, Outcome) {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let patience = Patience {
        limit: Duration::from_secs(60),
        wanted: &|| true,
    };
    let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push,
        fetched: true,
        unfetched: &unfetched,
    };
    let plan = session.plan(&repo, &branches, &request).expect("plan");
    let outcome = run_stopping(&repo, &plan, &|| false);
    (plan, outcome)
}

#[test]
fn a_merge_does_not_move_a_branch_that_another_worktree_has_checked_out() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["worktree", "add", "-q", "--force", "../second", "feat"]);
    let start = rev(&fixture, "HEAD");

    let (plan, outcome) = merging(&fixture, false);

    done(&outcome);
    assert!(
        matches!(plan.skip, Some(Skip::Elsewhere(_))),
        "{:?}",
        plan.skip
    );
    assert_eq!(rev(&fixture, "HEAD"), start);
}

#[test]
fn a_plain_push_after_a_rebase_brings_no_copy_of_a_removed_commit_back() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    done(&catchup(&fixture, How::default()).1);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD^"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    let kept = on_remote(&fixture, "feat");

    let (plan, outcome) = merging(&fixture, true);

    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(
        plan.push,
        Push::TakenOff {
            remote: "origin".to_string()
        }
    );
    assert_eq!(on_remote(&fixture, "feat"), kept);
}

fn emptied(plan: &Plan) -> Vec<String> {
    plan.emptied().into_iter().map(|out| out.subject).collect()
}

/// Somebody else commits `file` on `branch` and pushes it.
fn their_commit(fixture: &Fixture, branch: &str, file: &str, text: &str, message: &str) {
    elsewhere(fixture, branch, |git| {
        fs::write(fixture.dir.path().join("other").join(file), text).expect("write");
        git(&["add", "-f", "--", file]);
        git(&["commit", "-q", "-m", message]);
        git(&["push", "-q", "origin", branch]);
    });
}

#[test]
fn an_update_after_a_squashed_parent_replays_only_what_is_the_childs() {
    let fixture = stack();
    their_commit(&fixture, "child", "t1", "t", "theirs");
    squash_on_host(&fixture, "parent");
    fixture.git(&["branch", "-q", "-D", "parent"]);
    fixture.commit("local");

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert_eq!(plan.skip, None);
    assert_eq!(left(&plan), [("p1", Why::Finished), ("p2", Why::Finished)]);
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["local", "theirs", "c1"]
    );
}

#[test]
fn a_commit_that_the_update_empties_is_said_to_be_left_out() {
    let fixture = feature();
    their_commit(&fixture, "feat", "same", "s", "same there");
    commit_text(&fixture, "same", "s", "same here");
    fixture.commit("local");

    let (plan, outcome) = catchup(&fixture, PUSH);

    assert_eq!(plan.skip, None);
    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(emptied(&plan), ["same here"]);
    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["local", "same there", "mine"]
    );
}

#[test]
fn an_ignored_file_in_the_way_of_the_update_stays() {
    let fixture = feature();
    their_commit(&fixture, "feat", "secret", "theirs", "theirs");
    write(&fixture, ".git/info/exclude", "secret\n");
    write(&fixture, "secret", "for myself");
    fixture.commit("local");

    assert_eq!(
        skipped(&fixture, How::default()),
        Skip::InTheWay(vec!["secret".into()])
    );
    assert_eq!(read(&fixture, "secret"), "for myself");
}

#[test]
fn an_ignored_file_that_only_a_commit_replayed_by_the_update_brings_stays() {
    let fixture = feature();
    their_commit(&fixture, "feat", "theirs", "x", "theirs");
    commit_text(&fixture, "secret", "tracked for a while", "add");
    fixture.git(&["rm", "-q", "secret"]);
    fixture.git(&["commit", "-q", "-m", "remove"]);
    write(&fixture, ".git/info/exclude", "secret\n");
    write(&fixture, "secret", "for myself");

    assert_eq!(
        skipped(&fixture, How::default()),
        Skip::InTheWay(vec!["secret".into()])
    );
    assert_eq!(read(&fixture, "secret"), "for myself");
}

/// Two commits to replay, and `body` run by git before it makes the second copy.
fn stopped_at_the_second(body: &str) -> (Fixture, String, Outcome) {
    let fixture = feature();
    fixture.commit("second");
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    let seen = fixture.dir.path().join("first-done");
    let seen = seen.display();
    hook(
        &fixture,
        "prepare-commit-msg",
        &format!("if [ -e '{seen}' ]; then\n{body}\nexit 1\nfi\n: > '{seen}'"),
    );
    let (_, outcome) = catchup(&fixture, How::default());
    (fixture, start, outcome)
}

/// The rebase is left in progress, and `git rebase --abort` ends it.
fn assert_left_in_the_rebase(fixture: &Fixture, outcome: &Outcome, because: &str) {
    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    let Restored::Left { why } = &failure.restored else {
        panic!("{failure:?}");
    };
    assert!(why.starts_with(because), "{why}");
    assert!(fixture.work.join(".git/rebase-merge").exists());
}

#[test]
fn what_something_else_stages_during_a_stopped_rebase_stays() {
    let (fixture, start, outcome) =
        stopped_at_the_second("echo other > other-file\ngit add other-file");

    assert_left_in_the_rebase(
        &fixture,
        &outcome,
        "the index holds changes of something else",
    );
    assert_eq!(read(&fixture, "other-file"), "other\n");
    assert_eq!(fixture.git(&["ls-files", "other-file"]), "other-file");
    assert_eq!(rev(&fixture, "feat"), start);
}

#[test]
fn what_something_else_commits_during_a_stopped_rebase_stays() {
    let (fixture, start, outcome) =
        stopped_at_the_second("git -c core.hooksPath=/dev/null commit -q --allow-empty -m hooked");

    assert_left_in_the_rebase(
        &fixture,
        &outcome,
        "something else committed during the rebase",
    );
    assert_eq!(fixture.git(&["log", "-1", "--format=%s", "HEAD"]), "hooked");
    assert_eq!(rev(&fixture, "feat"), start);
}

#[test]
fn a_branch_that_something_else_moved_during_a_stopped_rebase_is_left() {
    let (fixture, _, outcome) = stopped_at_the_second("git update-ref refs/heads/feat main");

    assert_left_in_the_rebase(&fixture, &outcome, "the rebase in progress is not the one");
    assert_eq!(rev(&fixture, "feat"), rev(&fixture, "main"));
}

#[test]
fn a_rebase_of_the_user_that_is_in_progress_is_left_alone() {
    let fixture = feature();
    main_moves(&fixture, "mine", "conflicting");
    fixture.git(&["fetch", "-q"]);
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&fixture.work)
        .args(["rebase", "origin/main"])
        .output()
        .expect("git");
    assert!(!status.status.success());

    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push: false,
        fetched: true,
        unfetched: &[],
    };
    let plan = session
        .plan_rebase(&repo, &branches, &request, false)
        .expect("plan");

    assert_eq!(plan.skip, Some(Skip::InProgress("rebase")));
}

#[test]
fn a_change_that_git_does_not_look_at_skips_the_branch() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["update-index", "--assume-unchanged", "mine"]);
    write(&fixture, "mine", "hidden");

    assert!(matches!(skipped(&fixture, How::default()), Skip::Hidden(_)));
}

#[test]
fn without_reflogs_nothing_is_rebased() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["config", "core.logAllRefUpdates", "false"]);

    assert_eq!(skipped(&fixture, How::default()), Skip::NoReflog);
}

#[test]
fn a_commit_that_the_base_does_not_stand_for_would_be_lost() {
    let fixture = stack();
    // The parent takes the work of the child, and then amends it: the child made that commit, so
    // it is not left out as one of the parent.
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["merge", "-q", "--ff-only", "child"]);
    write(&fixture, "c1", "changed");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "c1 changed"]);
    fixture.git(&["switch", "-q", "child"]);
    fixture.commit("c2");
    fixture.git(&["config", "branch.child.base", "parent"]);

    let Skip::WouldLose { commits, .. } = skipped(&fixture, How::default()) else {
        panic!("not would-lose");
    };

    let named: Vec<&str> = commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(named, ["c1"]);
}

#[test]
fn a_merge_among_the_commits_of_a_parent_that_landed_is_not_flattened() {
    let fixture = fixture();
    fixture.branch_with_commit("side");
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    fixture.commit("p1");
    fixture.git(&["merge", "-q", "--no-ff", "--no-edit", "side"]);
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "child"]);
    fixture.commit("c1");
    fixture.git(&["branch", "-q", "-D", "side"]);
    squash_on_host(&fixture, "parent");
    fixture.git(&["branch", "-q", "-D", "parent"]);
    fixture.git(&["config", "branch.child.base", "origin/main"]);

    assert!(matches!(skipped(&fixture, How::default()), Skip::Merges(_)));
}

#[test]
fn a_replayed_commit_that_replaces_a_submodule_does_not_remove_its_folder() {
    let fixture = feature();
    let head = rev(&fixture, "HEAD");
    fixture.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},lib"),
    ]);
    fixture.git(&["commit", "-q", "-m", "lib"]);
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    fixture.git(&["rm", "-q", "--cached", "lib"]);
    write(&fixture, "lib", "a file");
    fixture.git(&["add", "lib"]);
    fixture.git(&["commit", "-q", "-m", "lib is a file"]);
    fixture.git(&["rm", "-q", "lib"]);
    fixture.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},lib"),
    ]);
    fixture.git(&["commit", "-q", "-m", "lib is a submodule again"]);
    write(&fixture, "lib/code", "in work");
    main_moves(&fixture, "theirs", "x");

    let skip = skipped(&fixture, How::default());

    assert!(matches!(skip, Skip::InTheWay(_)), "{skip:?}");
    assert_eq!(read(&fixture, "lib/code"), "in work");
}

#[test]
fn settings_of_the_config_do_not_change_what_is_replayed() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--allow-empty", "-m", "# not a comment"]);
    fixture.git(&["notes", "add", "-m", "a note", "HEAD"]);
    main_moves(&fixture, "theirs", "x");
    for (key, value) in [
        ("rebase.instructionFormat", "%an %s"),
        ("rebase.missingCommitsCheck", "error"),
        ("rebase.abbreviateCommands", "true"),
        ("core.commentChar", ";"),
        ("rerere.enabled", "true"),
        ("rerere.autoUpdate", "true"),
        ("notes.rewriteRef", "refs/notes/commits"),
        ("notes.rewrite.rebase", "true"),
        ("merge.renames", "false"),
    ] {
        fixture.git(&["config", key, value]);
    }

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(
        subjects(&fixture, "origin/main..HEAD"),
        ["# not a comment", "mine"]
    );
    assert_eq!(fixture.git(&["notes", "show", "HEAD"]), "a note");
}

#[test]
fn a_conflict_that_rerere_has_seen_is_still_a_conflict() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    commit_text(&fixture, "code", "mine\n", "add");
    fixture.git(&["config", "rerere.enabled", "true"]);
    fixture.git(&["config", "rerere.autoUpdate", "true"]);
    main_moves(&fixture, "code", "theirs\n");
    fixture.git(&["fetch", "-q"]);
    // The user resolves it once, and takes the rebase back.
    let rebase = || {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&fixture.work)
            .args(["rebase", "origin/main"])
            .output()
            .expect("git")
    };
    assert!(!rebase().status.success());
    write(&fixture, "code", "both\n");
    fixture.git(&["add", "code"]);
    fixture.git(&["-c", "core.editor=true", "rebase", "--continue"]);
    fixture.git(&["reset", "-q", "--hard", "ORIG_HEAD"]);
    let start = rev(&fixture, "HEAD");

    let (_, outcome) = catchup(&fixture, How::default());

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_signed_commit_is_signed_again_with_the_signer_of_the_user() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let signer = fixture.dir.path().join("signer");
    fs::write(
        &signer,
        "#!/bin/sh\ncat >/dev/null\necho '[GNUPG:] SIG_CREATED D' >&2\nprintf -- '-----BEGIN PGP SIGNATURE-----\\nfake\\n-----END PGP SIGNATURE-----\\n'\n",
    )
    .expect("write");
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o755)).expect("chmod");
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.program", &signer.display().to_string()]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    let commit = fixture.git(&["cat-file", "commit", "HEAD"]);
    assert!(commit.contains("gpgsig "), "{commit}");
}

/// The message of `commit`, byte for byte.
fn message(fixture: &Fixture, commit: &str) -> Vec<u8> {
    let repo = git2::Repository::open(&fixture.work).expect("repo");
    let found = repo.revparse_single(commit).expect("commit");
    found
        .peel_to_commit()
        .expect("commit")
        .message_raw_bytes()
        .to_vec()
}

/// One commit for each message, with the encoding that it says it has.
fn commit_messages(fixture: &Fixture, messages: &[(&str, &str, &[u8])]) {
    let file = fixture.dir.path().join("message");
    for &(name, encoding, text) in messages {
        fs::write(&file, text).expect("write");
        write(fixture, name, name);
        fixture.git(&["add", name]);
        fixture.git(&[
            "-c",
            &format!("i18n.commitEncoding={encoding}"),
            "commit",
            "-q",
            "--cleanup=verbatim",
            "--allow-empty-message",
            "-F",
            &file.display().to_string(),
        ]);
    }
}

#[test]
fn messages_are_kept_byte_for_byte_whatever_they_hold() {
    let fixture = feature();
    commit_messages(
        &fixture,
        &[
            ("none", "UTF-8", b""),
            ("hash", "UTF-8", b"subject\n\n# a line\n; another\n"),
            ("blank", "UTF-8", b"subject\n\nbody\n\n\n\n"),
        ],
    );
    main_moves(&fixture, "theirs", "x");
    let messages = || -> Vec<Vec<u8>> {
        (0..3)
            .map(|back| message(&fixture, &format!("HEAD~{back}")))
            .collect()
    };
    let before = messages();

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(messages(), before);
}

#[test]
fn a_message_that_git_would_encode_anew_takes_the_branch_back() {
    let fixture = feature();
    commit_messages(&fixture, &[("latin", "ISO-8859-1", b"caf\xe9\n")]);
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");

    let (_, outcome) = catchup(&fixture, How::default());

    let why = assert_failed_and_back(&fixture, &outcome, &start);
    assert!(why.contains("did not keep"), "{why}");
}

#[test]
fn an_amend_is_not_pushed_over_without_the_lease_either() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);

    let (plan, outcome) = catchup(&fixture, PUSH);

    assert_eq!(plan.skip, None);
    assert_eq!(
        plan.push,
        Push::Diverged {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
}

#[test]
fn nothing_is_forced_when_it_cannot_be_known_what_was_removed() {
    let fixture = feature();
    fixture.commit("second");
    fixture.git(&["push", "-q", "origin", "feat"]);
    main_moves(&fixture, "theirs", "x");
    done(&catchup(&fixture, How::default()).1);
    // The remote branch is deleted and made again without the last commit: git saw it appear
    // after that was made.
    let first = on_remote(&fixture, "feat^");
    fixture.delete_on_remote("feat");
    fixture.git(&["fetch", "-q", "--prune"]);
    fixture.git_in(&fixture.remote, &["branch", "feat", &first]);

    let (plan, outcome) = catchup(&fixture, LEASE);

    assert!(
        matches!(plan.push, Push::Unknowable { .. }),
        "{:?} {:?}",
        plan.skip,
        plan.push
    );
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), first);
}

#[test]
fn the_lease_holds_the_commit_that_was_checked_even_after_a_fetch() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let (repo, plan) = planned(&fixture, LEASE);
    // Somebody pushes, and something here fetches it, right after the remote was asked.
    let wrapper = fixture.dir.path().join("upload-pack");
    let remote = fixture.remote.display();
    let work = fixture.work.display();
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ngit upload-pack \"$@\"\nunset GIT_DIR\nnew=$(git --git-dir='{remote}' commit-tree -m colleague -p refs/heads/feat 'refs/heads/feat^{{tree}}')\ngit --git-dir='{remote}' update-ref refs/heads/feat \"$new\"\ngit -C '{work}' fetch -q --upload-pack=git-upload-pack origin\n"
        ),
    )
    .expect("write");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    fixture.git(&[
        "config",
        "remote.origin.uploadpack",
        &wrapper.display().to_string(),
    ]);

    let outcome = run_stopping(&repo, &plan, &|| false);

    assert!(matches!(done(&outcome), Pushed::Failed(_)), "{outcome:?}");
    assert_eq!(
        fixture.git_in(&fixture.remote, &["log", "-1", "--format=%s", "feat"]),
        "colleague"
    );
}

/// Two commits of the branch, `main` moved on, and `body` run once, by git right after it has
/// made a copy: with `first`, the first one, and else the second.
fn tampering(
    first: bool,
    arrange: impl FnOnce(&Fixture),
    body: &str,
) -> (Fixture, String, Outcome) {
    let fixture = feature();
    arrange(&fixture);
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    let seen = fixture.dir.path().join("seen");
    let seen = seen.display();
    let wanted = if first { 1 } else { 2 };
    hook(
        &fixture,
        "post-commit",
        &format!(
            "echo >> '{seen}'\n[ $(wc -l < '{seen}') -eq {wanted} ] || exit 0\nexport GIT_CONFIG_PARAMETERS=\"'core.hooksPath=/dev/null'\"\n{body}"
        ),
    );
    let (_, outcome) = catchup(&fixture, How::default());
    (fixture, start, outcome)
}

fn second(fixture: &Fixture) {
    fixture.commit("second");
}

/// The result is refused, and the branch is back.
fn assert_refused(fixture: &Fixture, outcome: &Outcome, start: &str) {
    let why = assert_failed_and_back(fixture, outcome, start);
    assert!(
        why.contains("did not keep") || why.contains("commits of its own"),
        "{why}"
    );
}

#[test]
fn a_copy_that_got_another_parent_is_not_taken() {
    let (fixture, start, outcome) = tampering(
        false,
        second,
        "seed=$(git rev-list --max-parents=0 HEAD)\nnew=$(git cat-file commit HEAD | awk -v s=\"$seed\" '{print} /^parent / && !d {print \"parent \" s; d=1}' | git hash-object -t commit -w --stdin)\ngit update-ref --no-deref HEAD \"$new\"",
    );

    assert_refused(&fixture, &outcome, &start);
}

#[test]
fn a_copy_that_got_another_tree_is_not_taken() {
    let (fixture, start, outcome) = tampering(
        false,
        second,
        "echo more >> mine\ngit add mine\ntree=$(git write-tree)\nnew=$(git cat-file commit HEAD | sed \"1s/.*/tree $tree/\" | git hash-object -t commit -w --stdin)\ngit update-ref --no-deref HEAD \"$new\"",
    );

    assert_refused(&fixture, &outcome, &start);
}

#[test]
fn a_copy_that_disappears_is_not_taken_for_one_that_became_empty() {
    let (fixture, start, outcome) = tampering(false, second, "git reset -q --hard HEAD^");

    assert_refused(&fixture, &outcome, &start);
}

#[test]
fn an_empty_commit_that_disappears_is_not_taken_for_one_that_became_empty() {
    let empty = |fixture: &Fixture| {
        fixture.git(&["commit", "-q", "--allow-empty", "-m", "on purpose"]);
    };
    let (fixture, start, outcome) = tampering(false, empty, "git reset -q --hard HEAD^");

    assert_refused(&fixture, &outcome, &start);
}

#[test]
fn an_empty_copy_of_a_commit_that_the_base_has_is_not_taken() {
    let same = |fixture: &Fixture| commit_text(fixture, "theirs", "x", "same here");
    // `theirs` is in the base: git drops that commit, and the hook makes it again, empty.
    let (fixture, start, outcome) =
        tampering(true, same, "git commit -q --allow-empty -C refs/heads/feat");

    assert_refused(&fixture, &outcome, &start);
}

#[test]
fn an_own_commit_that_landed_is_dropped_as_empty_and_not_as_a_parents() {
    let fixture = feature();
    fixture.commit("second");
    their_commit(&fixture, "main", "mine", "mine", "the same in main");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(left(&plan), []);
    assert_eq!(emptied(&plan), ["mine"]);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["second"]);
}

#[test]
fn after_an_update_the_fork_is_the_last_commit_of_the_parent_that_the_branch_has_now() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    fixture.commit("p1");
    fixture.git(&["push", "-q", "-u", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "child"]);
    fixture.git(&["push", "-q", "-u", "origin", "child"]);
    // Somebody else adds to the parent, and then to the child on top of that.
    elsewhere(&fixture, "parent", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "p2"]);
        git(&["push", "-q", "origin", "parent", "HEAD:child"]);
    });
    fixture.git(&["fetch", "-q"]);
    their_commit(&fixture, "child", "c1", "c1", "c1");
    squash_on_host(&fixture, "parent");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(left(&plan), [("p1", Why::Finished), ("p2", Why::Finished)]);
    assert_eq!(emptied(&plan), [""; 0]);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["c1"]);
}

#[test]
fn a_commit_that_the_base_has_above_the_fork_is_not_replayed() {
    let fixture = stack();
    fixture.commit("c2");
    fixture.git(&["push", "-q", "origin", "child"]);
    // The host lands the parent, and then the first commit of the child.
    elsewhere(&fixture, "main", |git| {
        git(&["merge", "-q", "--no-ff", "-m", "parent", "origin/parent"]);
        git(&["merge", "-q", "--no-ff", "-m", "first", "origin/child^"]);
        git(&["push", "-q", "origin", "main"]);
        git(&["push", "-q", "origin", ":parent"]);
    });
    fixture.git(&["branch", "-q", "-D", "parent"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(emptied(&plan), [""; 0]);
    assert_eq!(subjects(&fixture, "origin/main..HEAD"), ["c2"]);
}

#[test]
fn commits_of_a_target_on_top_of_the_upstream_are_not_copied_by_the_update() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);
    main_moves(&fixture, "theirs", "x");
    fixture.git(&["pull", "-q", "--ff-only", "origin", "main"]);
    fixture.commit("mine");
    their_commit(&fixture, "feat", "other", "o", "colleague");

    assert!(matches!(
        skipped(&fixture, How::default()),
        Skip::TargetCommits { .. }
    ));
}

#[test]
fn an_ignored_file_that_appears_during_a_stopped_rebase_is_not_overwritten() {
    let fixture = feature();
    fixture.commit("second");
    fixture.commit("third");
    main_moves(&fixture, "theirs", "x");
    write(&fixture, ".git/info/exclude", "third\n");
    let seen = fixture.dir.path().join("first-done");
    let seen = seen.display();
    hook(
        &fixture,
        "prepare-commit-msg",
        &format!("if [ -e '{seen}' ]; then\necho for myself > third\nexit 1\nfi\n: > '{seen}'"),
    );

    let (_, outcome) = catchup(&fixture, How::default());

    assert_left_in_the_rebase(&fixture, &outcome, "third is in the way");
    assert_eq!(read(&fixture, "third"), "for myself\n");
}

/// A last line of defence, against a mistake in the plan.
#[test]
fn a_commit_that_the_plan_does_not_account_for_takes_the_branch_back() {
    let fixture = stack();
    fixture.git(&["branch", "-q", "-D", "parent"]);
    squash_on_host(&fixture, "parent");
    let start = rev(&fixture, "HEAD");
    let (repo, mut plan) = planned(&fixture, How::default());
    plan.left_out.clear();

    let Outcome::Failed(failure) = run_stopping(&repo, &plan, &|| false) else {
        panic!("not failed");
    };

    assert!(
        failure.why.ends_with("would not be in the result"),
        "{failure:?}"
    );
    assert_eq!(rev(&fixture, "HEAD"), start);
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

/// `feat` whose second commit brings `a-first` and `z-last`, planned, with a filter that fails
/// once on `z-last` and runs `before` when it does: `a-first` is written by then.
fn half_checked_out(before: &str) -> (Fixture, String, Outcome) {
    let fixture = feature();
    fixture.commit("kept");
    write(&fixture, "a-first", "one");
    write(&fixture, "z-last", "boom");
    fixture.git(&["add", "--", "a-first", "z-last"]);
    fixture.git(&["commit", "-q", "-m", "two files"]);
    main_moves(&fixture, "theirs", "x");
    let start = rev(&fixture, "HEAD");
    let (repo, plan) = planned(&fixture, How::default());
    filter_that_fails_once(&fixture);
    let script = fixture.dir.path().join("smudge");
    let body = fs::read_to_string(&script).expect("script");
    let body = body.replace("exit 1", &format!("{before}; exit 1"));
    fs::write(&script, body).expect("write");

    let outcome = run_stopping(&repo, &plan, &|| false);

    (fixture, start, outcome)
}

#[test]
fn a_file_that_a_failed_checkout_left_as_the_start_has_it_does_not_stop_the_way_back() {
    let (fixture, start, outcome) = half_checked_out("true");

    assert_failed_and_back(&fixture, &outcome, &start);
    assert_eq!(read(&fixture, "a-first"), "one");
}

#[test]
fn a_file_in_the_way_back_that_differs_stays_and_abort_is_not_said_to_be_enough() {
    let (fixture, _, outcome) = half_checked_out("echo mine > a-first");

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    let Restored::Left { why } = failure.restored else {
        panic!("{failure:?}");
    };
    assert!(why.starts_with("a-first is in the way; "), "{why}");
    assert!(why.contains("first move what you want to keep"), "{why}");
    assert_eq!(read(&fixture, "a-first"), "mine\n");
}

#[test]
fn a_second_run_in_the_same_work_tree_waits_for_no_one_and_changes_nothing() {
    let fixture = feature();
    main_moves(&fixture, "theirs", "x");
    let (repo, plan) = planned(&fixture, How::default());
    let (other_repo, other_plan) = planned(&fixture, How::default());
    let second = std::cell::RefCell::new(None);

    // The stop is asked between the steps, with the first run at work.
    let outcome = run_stopping(&repo, &plan, &|| {
        let run = run_stopping(&other_repo, &other_plan, &|| false);
        second.borrow_mut().get_or_insert(run);
        false
    });

    done(&outcome);
    assert_eq!(
        second.into_inner(),
        Some(Outcome::Stale(
            "another `git catchup` is at work here".to_string()
        ))
    );
}

const SECRET: &str = "the first secret line\nthe second secret line\n";

/// `feat` with what `work` committed, pushed, which a colleague then took off the remote again,
/// and fetched here. Returns the removed tip.
fn taken_off_there(work: impl FnOnce(&Fixture)) -> (Fixture, String) {
    let fixture = feature();
    let kept = rev(&fixture, "HEAD");
    work(&fixture);
    fixture.git(&["push", "-q", "origin", "feat"]);
    let removed = rev(&fixture, "HEAD");
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", &kept]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    fixture.git(&["fetch", "-q"]);
    (fixture, removed)
}

fn secret(fixture: &Fixture) {
    commit_text(fixture, "secret", SECRET, "secret");
}

/// What a run makes of the branch after `then`, pushed plainly and with the lease of a rebase:
/// whether the push went through, which it must not do partly.
fn pushes(work: fn(&Fixture), then: impl Fn(&Fixture, &str)) -> [bool; 2] {
    [false, true].map(|rebase| {
        let (fixture, removed) = taken_off_there(work);
        then(&fixture, &removed);
        let before = on_remote(&fixture, "feat");
        let (plan, outcome) = if rebase {
            main_moves(&fixture, "theirs-on-main", "main");
            catchup(&fixture, LEASE)
        } else {
            merging(&fixture, true)
        };
        let pushed = *done(&outcome) == Pushed::Done;
        if pushed {
            assert_eq!(on_remote(&fixture, "feat"), rev(&fixture, "HEAD"));
        } else {
            // A rebase can find it before the push does, and then leaves the branch as it is.
            let remote = "origin".to_string();
            assert!(
                matches!(plan.skip, Some(Skip::Removed { .. }))
                    || plan.push == Push::TakenOff { remote },
                "rebase: {rebase}: {:?} {:?}",
                plan.skip,
                plan.push
            );
            assert_eq!(on_remote(&fixture, "feat"), before);
        }
        pushed
    })
}

const PUSHED: [bool; 2] = [true, true];
const REFUSED: [bool; 2] = [false, false];

fn reset(fixture: &Fixture, how: &str) {
    fixture.git(&["reset", "-q", how, "origin/feat"]);
}

#[test]
fn new_work_is_pushed_after_the_removal_was_taken_with_a_hard_reset() {
    let pushed = pushes(secret, |fixture, _| {
        reset(fixture, "--hard");
        commit_text(fixture, "new", "unrelated new work", "new");
    });

    assert_eq!(pushed, PUSHED);
}

#[test]
fn new_work_is_pushed_after_a_rebase_of_another_computer_was_taken_with_a_hard_reset() {
    for rebase in [false, true] {
        let fixture = feature();
        commit_text(&fixture, "more", "more of my own work", "more");
        fixture.git(&["push", "-q", "origin", "feat"]);
        main_moves(&fixture, "newer", "newer main");
        elsewhere(&fixture, "feat", |git| {
            git(&["rebase", "-q", "origin/main"]);
            git(&["push", "-q", "--force", "origin", "feat"]);
        });
        fixture.git(&["fetch", "-q"]);
        reset(&fixture, "--hard");
        commit_text(&fixture, "more", "more of my own work, and on", "on");

        // A new commit on the base would make --rebase replay what was not made here: skipped.
        let (_, outcome) = if rebase {
            catchup(&fixture, LEASE)
        } else {
            merging(&fixture, true)
        };

        assert_eq!(*done(&outcome), Pushed::Done, "rebase: {rebase}");
        assert_eq!(on_remote(&fixture, "feat"), rev(&fixture, "HEAD"));
    }
}

#[test]
fn new_work_is_pushed_when_the_upstream_has_moved_on_since_the_reset() {
    let pushed = pushes(secret, |fixture, _| {
        reset(fixture, "--hard");
        commit_text(fixture, "new", "unrelated new work", "new");
        // Apart from the reflog entry of the reset, the upstream is not at that tip any more.
        std::thread::sleep(Duration::from_millis(1100));
        their_commit(fixture, "feat", "theirs", "theirs", "theirs");
    });

    assert_eq!(pushed, PUSHED);
}

#[test]
fn removed_content_that_was_reset_softly_and_committed_again_is_not_pushed() {
    for message in ["secret", "another message"] {
        let pushed = pushes(secret, |fixture, _| {
            reset(fixture, "--soft");
            fixture.git(&["commit", "-q", "-m", message]);
        });

        assert_eq!(pushed, REFUSED, "{message}");
    }
}

#[test]
fn removed_content_is_not_pushed_with_one_more_file() {
    let pushed = pushes(secret, |fixture, _| {
        reset(fixture, "--soft");
        write(fixture, "new", "unrelated new work");
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-m", "both"]);
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn removed_files_are_not_pushed_spread_over_two_commits() {
    let two = |fixture: &Fixture| {
        write(fixture, "one", "one");
        write(fixture, "two", "two");
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-m", "secrets"]);
    };
    let pushed = pushes(two, |fixture, _| {
        reset(fixture, "--mixed");
        for file in ["one", "two"] {
            fixture.git(&["add", "--", file]);
            fixture.git(&["commit", "-q", "-m", file]);
        }
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn removed_lines_are_not_pushed_in_a_file_that_was_edited() {
    let pushed = pushes(secret, |fixture, _| {
        reset(fixture, "--hard");
        for line in SECRET.lines() {
            commit_text(fixture, "secret", &format!("new\n  {line}\n"), line);
        }
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn a_cherry_pick_of_a_removed_commit_is_not_pushed() {
    let pushed = pushes(secret, |fixture, removed| {
        reset(fixture, "--hard");
        fixture.git(&["cherry-pick", removed]);
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn the_message_author_and_date_of_a_removed_commit_are_not_pushed_again() {
    let pushed = pushes(secret, |fixture, removed| {
        reset(fixture, "--hard");
        write(fixture, "new", "unrelated new work");
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-C", removed]);
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn new_work_in_a_file_of_a_removed_commit_is_pushed_without_its_lines() {
    let pushed = pushes(secret, |fixture, _| {
        reset(fixture, "--hard");
        commit_text(fixture, "secret", "a file of the same name, new", "new");
    });

    assert_eq!(pushed, PUSHED);
}

#[test]
fn a_removed_deletion_is_not_made_again() {
    let delete = |fixture: &Fixture| {
        fixture.git(&["rm", "-q", "mine"]);
        fixture.git(&["commit", "-q", "-m", "delete"]);
    };
    let pushed = pushes(delete, |fixture, _| {
        reset(fixture, "--hard");
        fixture.git(&["rm", "-q", "mine"]);
        fixture.git(&["commit", "-q", "-m", "delete once more"]);
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn a_removed_change_of_mode_is_not_made_again() {
    let executable = |fixture: &Fixture| {
        fixture.git(&["update-index", "--chmod=+x", "mine"]);
        fixture.git(&["commit", "-q", "-m", "executable"]);
        fixture.git(&["checkout", "-q", "--", "mine"]);
    };
    let pushed = pushes(executable, |fixture, _| {
        reset(fixture, "--hard");
        fixture.git(&["update-index", "--chmod=+x", "mine"]);
        fixture.git(&["commit", "-q", "-m", "once more"]);
        fixture.git(&["checkout", "-q", "--", "mine"]);
    });

    assert_eq!(pushed, REFUSED);
}

#[test]
fn what_the_upstream_has_of_a_removed_commit_is_no_sign() {
    let fixture = feature();
    commit_text(&fixture, "more", "more of my own work", "more");
    fixture.git(&["push", "-q", "origin", "feat"]);
    // Replaced on another computer: the commit is gone, and its content is there.
    their_amend(&fixture, "feat", "said otherwise");
    fixture.git(&["fetch", "-q"]);
    reset(&fixture, "--hard");
    commit_text(
        &fixture,
        "copy",
        "more of my own work",
        "a copy of the file",
    );
    commit_text(&fixture, "more", "something else now", "without the line");
    let both = "on top of it\nmore of my own work";
    commit_text(&fixture, "more", both, "with the line again");

    let (_, outcome) = merging(&fixture, true);

    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(on_remote(&fixture, "feat"), rev(&fixture, "HEAD"));
}

#[test]
fn without_a_reset_an_amend_that_says_it_all_otherwise_stays_refused() {
    let fixture = feature();
    let kept = rev(&fixture, "HEAD");
    secret(&fixture);
    fixture.git(&["push", "-q", "origin", "feat"]);
    write(&fixture, "secret", "in other words");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "reworded"]);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", &kept]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });

    let (plan, outcome) = merging(&fixture, true);

    let remote = "origin".to_string();
    assert_eq!(plan.push, Push::TakenOff { remote });
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), kept);
}

fn their_amend(fixture: &Fixture, branch: &str, message: &str) {
    elsewhere(fixture, branch, |git| {
        git(&["commit", "-q", "--amend", "-m", message]);
        git(&["push", "-q", "--force", "origin", branch]);
    });
}
