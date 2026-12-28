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
    assert!(why.contains("conflicts in code"), "{why}");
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
    assert!(why.contains("conflicts in mine"), "{why}");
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

    assert!(matches!(
        skipped(&fixture, How::default()),
        Skip::Elsewhere(_)
    ));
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

#[test]
fn an_own_commit_that_the_parent_took_and_amended_is_not_left_out() {
    let fixture = stack();
    // The parent takes the work of the child, and then amends it: the child made that commit, so
    // it is not left out as one of the parent.
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["merge", "-q", "--ff-only", "child"]);
    write(&fixture, "c1", "changed");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "c1 changed"]);
    fixture.git(&["switch", "-q", "child"]);
    fixture.git(&["config", "branch.child.base", "parent"]);
    let start = rev(&fixture, "HEAD");

    catchup(&fixture, How::default());

    assert_eq!(rev(&fixture, "HEAD"), start);
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}
