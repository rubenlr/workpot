//! `catchup --push` of a branch that is built on another one: commits that were taken off the
//! upstream of that base must not be published through this branch, and nothing else may hold
//! the push back.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::fs;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    AllSession, Outcome, Plan, Push, Pushed, Request, Runner, Session, Skip, execute,
};
use workpot_git::fetch::{Asking, Unfetched, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

/// A line that is long enough to be a sign of its commit.
const SECRET: &str = "password = correct horse battery staple\n";

#[derive(Clone, Copy, Debug)]
enum How {
    Merge,
    Rebase,
}

fn fetched(fixture: &Fixture) -> (Repo, Branches, Vec<Unfetched>) {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let patience = Patience {
        limit: Duration::from_secs(60),
        wanted: &|| true,
    };
    let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
    let branches = Branches::read(&repo, &[]).expect("branches");
    (repo, branches, unfetched)
}

/// `catchup --push`, or with `--rebase --force-with-lease`, of the current branch.
fn catch_up(fixture: &Fixture, how: How) -> Plan {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let (repo, branches, unfetched) = fetched(fixture);
    let request = Request {
        push: true,
        fetched: true,
        unfetched: &unfetched,
    };
    let plan = match how {
        How::Merge => session.plan(&repo, &branches, &request),
        How::Rebase => session.plan_rebase(&repo, &branches, &request, true),
    }
    .expect("plan");
    let mut show = |_: &str| {};
    let mut runner = Runner {
        at_terminal: false,
        stop: &|| false,
        show: &mut show,
    };
    let outcome = execute(&repo, &plan, &mut runner);
    assert!(!outcome.incomplete(), "{outcome:?}");
    plan
}

/// `catchup --all --push`: the push of each branch, and whether it was done.
fn catch_up_all(fixture: &Fixture, how: How) -> Vec<(String, Option<Skip>, Push, bool)> {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = AllSession::start(&repo).expect("start");
    let (repo, branches, unfetched) = fetched(fixture);
    let request = Request {
        push: true,
        fetched: true,
        unfetched: &unfetched,
    };
    let recorded = session.record(&repo, &branches, false).expect("record");
    let mut show = |_: &str| {};
    let mut runner = Runner {
        at_terminal: false,
        stop: &|| false,
        show: &mut show,
    };
    let mut done = Vec::new();
    recorded
        .run(
            &repo,
            &branches,
            &request,
            matches!(how, How::Rebase).then_some(true),
            Some(&mut runner),
            &mut |branch| {
                let pushed = matches!(
                    branch.outcome,
                    Some(Outcome::Done {
                        pushed: Pushed::Done,
                        ..
                    })
                );
                done.push((
                    branch.name.clone(),
                    branch.plan.skip.clone(),
                    branch.plan.push.clone(),
                    pushed,
                ));
            },
        )
        .expect("run");
    done
}

fn commit(fixture: &Fixture, file: &str, text: &str, message: &str) {
    fs::write(fixture.work.join(file), text).expect("write");
    fixture.git(&["add", "--", file]);
    fixture.git(&["commit", "-q", "-m", message]);
}

fn push(fixture: &Fixture, name: &str) {
    fixture.git(&["push", "-q", "-u", "origin", name]);
}

/// A new branch with one commit, pushed.
fn start(fixture: &Fixture, name: &str, from: &str) {
    fixture.git(&["switch", "-q", "-c", name, from]);
    commit(fixture, name, &format!("work of {name}\n"), name);
    push(fixture, name);
}

/// Somebody else, in a clone of their own, on the branch `name` of the remote.
fn colleague(fixture: &Fixture, name: &str) -> impl Fn(&[&str]) -> String {
    let other = fixture.dir.path().join("other");
    if !other.exists() {
        fixture.git_in(fixture.dir.path(), &["clone", "-q", "remote.git", "other"]);
    }
    fixture.git_in(&other, &["fetch", "-q"]);
    let at = format!("origin/{name}");
    fixture.git_in(&other, &["switch", "-q", "-C", name, &at]);
    move |args| fixture.git_in(&other, args)
}

/// They take the last commit off the branch `name`.
fn take_off(fixture: &Fixture, name: &str) {
    let git = colleague(fixture, name);
    git(&["reset", "-q", "--hard", "HEAD~1"]);
    git(&["push", "-q", "--force", "origin", name]);
}

/// Whether the branch `name` of the remote has the secret, in any commit of its history.
fn published(fixture: &Fixture, name: &str) -> bool {
    let log = fixture.git_in(&fixture.remote, &["log", "-p", "--format=%s", name]);
    log.contains(SECRET.trim())
}

/// `parent` and `child` on it are pushed, then the secret is committed to `parent` and pushed;
/// `child` is checked out and does not have it yet.
fn removed_from_parent() -> Fixture {
    let fixture = fixture();
    start(&fixture, "parent", "main");
    start(&fixture, "child", "parent");
    fixture.git(&["switch", "-q", "parent"]);
    commit(&fixture, "secret", SECRET, "add the secret");
    push(&fixture, "parent");
    take_off(&fixture, "parent");
    fixture.git(&["switch", "-q", "child"]);
    fixture
}

fn assert_held(fixture: &Fixture, plan: &Plan, below: &str) {
    let Push::TakenOffBelow { base, upstream, .. } = &plan.push else {
        panic!("{:?} {:?}", plan.skip, plan.push);
    };
    assert_eq!(
        (base.as_str(), upstream.as_str()),
        (below, &*format!("origin/{below}"))
    );
    let message = plan.push.to_string();
    assert!(message.contains(&format!("origin/{below}")), "{message}");
    assert!(!published(fixture, "child"), "the secret is published");
}

#[test]
fn a_commit_removed_from_the_upstream_of_a_base_is_not_published() {
    for how in [How::Merge, How::Rebase] {
        let fixture = removed_from_parent();
        if matches!(how, How::Rebase) {
            commit(&fixture, "more", "more of the child\n", "more");
        }
        let remote = fixture.git_in(&fixture.remote, &["rev-parse", "child"]);

        let plan = catch_up(&fixture, how);

        assert_held(&fixture, &plan, "parent");
        assert!(!plan.steps.is_empty(), "{how:?}: the branch is caught up");
        assert_eq!(
            fixture.git_in(&fixture.remote, &["rev-parse", "child"]),
            remote
        );
        // Also in a later run, which fetches nothing new.
        assert_held(&fixture, &catch_up(&fixture, how), "parent");
    }
}

#[test]
fn a_copy_of_a_removed_commit_in_the_base_is_not_published() {
    let fixture = removed_from_parent();
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["commit", "-q", "--amend", "-m", "reworded"]);
    fixture.git(&["switch", "-q", "child"]);

    let plan = catch_up(&fixture, How::Merge);

    assert_held(&fixture, &plan, "parent");
}

#[test]
fn what_was_removed_from_a_grandparent_is_not_published_through_the_parent() {
    let fixture = fixture();
    start(&fixture, "grand", "main");
    start(&fixture, "parent", "grand");
    start(&fixture, "child", "parent");
    fixture.git(&["switch", "-q", "grand"]);
    commit(&fixture, "secret", SECRET, "add the secret");
    push(&fixture, "grand");
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["merge", "-q", "--no-edit", "grand"]);
    take_off(&fixture, "grand");
    fixture.git(&["switch", "-q", "child"]);

    let plan = catch_up(&fixture, How::Merge);

    assert_held(&fixture, &plan, "grand");
}

#[test]
fn a_run_over_all_branches_holds_back_what_a_base_had_removed() {
    for how in [How::Merge, How::Rebase] {
        // `parent` is the branch of somebody else, which the run leaves alone.
        let fixture = fixture();
        let theirs = |file: &str, text: &str| {
            fs::write(fixture.work.join(file), text).expect("write");
            fixture.git(&["add", "--", file]);
            let author = "Other <other@example.com>";
            fixture.git(&["commit", "-q", "--author", author, "-m", file]);
        };
        fixture.git(&["switch", "-q", "-c", "parent", "main"]);
        theirs("p", "work of somebody else\n");
        push(&fixture, "parent");
        start(&fixture, "child", "parent");
        start(&fixture, "grandchild", "child");
        fixture.git(&["switch", "-q", "parent"]);
        theirs("secret", SECRET);
        push(&fixture, "parent");
        take_off(&fixture, "parent");
        fixture.git(&["switch", "-q", "main"]);

        let done = catch_up_all(&fixture, how);

        let child = done.iter().find(|one| one.0 == "child").expect("child");
        assert!(
            matches!(&child.2, Push::TakenOffBelow { base, .. } if base == "parent"),
            "{how:?}: {done:?}"
        );
        assert!(!child.3, "{how:?}: {done:?}");
        assert!(!published(&fixture, "child"), "{how:?}: {done:?}");
        assert!(!published(&fixture, "grandchild"), "{how:?}: {done:?}");
        let above = done.iter().find(|one| one.0 == "grandchild");
        assert!(!above.expect("grandchild").3, "{how:?}: {done:?}");
    }
}

/// The push of `child` goes through.
fn assert_pushed(fixture: &Fixture, how: How) {
    let plan = catch_up(fixture, how);
    assert_eq!(plan.skip, None);
    assert!(
        matches!(plan.push, Push::To { .. } | Push::Lease { .. }),
        "{how:?}: {:?}",
        plan.push
    );
    assert_eq!(
        fixture.git_in(&fixture.remote, &["rev-parse", "child"]),
        fixture.git(&["rev-parse", "child"])
    );
}

/// A new commit on `child`, so that there is something to push.
fn work_on_child(fixture: &Fixture) {
    fixture.git(&["switch", "-q", "child"]);
    commit(fixture, "later", "later work of the child\n", "later");
}

fn parent_and_child() -> Fixture {
    let fixture = fixture();
    start(&fixture, "parent", "main");
    fixture.git(&["switch", "-q", "parent"]);
    commit(&fixture, "secret", SECRET, "add the secret");
    push(&fixture, "parent");
    start(&fixture, "child", "parent");
    fixture
}

#[test]
fn a_parent_that_the_user_rewrote_and_forced_up_holds_nothing_back() {
    let fixture = parent_and_child();
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    fixture.git(&["push", "-q", "--force", "origin", "parent"]);
    work_on_child(&fixture);

    assert_pushed(&fixture, How::Merge);
}

#[test]
fn old_commits_of_the_parent_that_the_child_has_published_hold_nothing_back() {
    let fixture = parent_and_child();
    take_off(&fixture, "parent");
    fixture.git(&["switch", "-q", "parent"]);
    fixture.git(&["fetch", "-q"]);
    fixture.git(&["reset", "-q", "--hard", "origin/parent"]);
    work_on_child(&fixture);

    assert_pushed(&fixture, How::Merge);
}

#[test]
fn a_parent_that_somebody_else_rebased_holds_nothing_back() {
    let fixture = fixture();
    start(&fixture, "parent", "main");
    start(&fixture, "child", "parent");
    fixture.git(&["switch", "-q", "parent"]);
    commit(&fixture, "secret", SECRET, "add the secret");
    push(&fixture, "parent");
    let git = colleague(&fixture, "main");
    fs::write(fixture.dir.path().join("other/base"), "of main\n").expect("write");
    git(&["add", "base"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["push", "-q", "origin", "main"]);
    let git = colleague(&fixture, "parent");
    git(&["rebase", "-q", "origin/main"]);
    git(&["push", "-q", "--force", "origin", "parent"]);
    fixture.git(&["fetch", "-q"]);
    fixture.git(&["reset", "-q", "--hard", "origin/parent"]);
    work_on_child(&fixture);

    assert_pushed(&fixture, How::Merge);
}

#[test]
fn a_parent_that_was_squashed_and_deleted_holds_nothing_back() {
    let fixture = fixture();
    start(&fixture, "parent", "main");
    start(&fixture, "child", "parent");
    let git = colleague(&fixture, "main");
    git(&["merge", "-q", "--squash", "origin/parent"]);
    git(&["commit", "-q", "-m", "squashed"]);
    git(&["push", "-q", "origin", "main"]);
    git(&["push", "-q", "origin", ":parent"]);
    work_on_child(&fixture);

    assert_pushed(&fixture, How::Rebase);
}

#[test]
fn a_parent_without_an_upstream_holds_nothing_back() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    commit(&fixture, "p", "work of the parent\n", "p");
    start(&fixture, "child", "parent");
    fixture.git(&["switch", "-q", "parent"]);
    commit(&fixture, "secret", SECRET, "add the secret");
    fixture.git(&["switch", "-q", "child"]);

    assert_pushed(&fixture, How::Merge);
    assert!(published(&fixture, "child"));
}

#[test]
fn a_removed_commit_that_is_back_holds_nothing_back() {
    // On the upstream of the base, on the default branch, and there with more in the file.
    for place in ["parent", "main", "main, changed"] {
        let fixture = removed_from_parent();
        let branch = if place == "parent" { "parent" } else { "main" };
        let git = colleague(&fixture, branch);
        let text = if place == "main, changed" {
            format!("a line before it\n{SECRET}")
        } else {
            SECRET.to_string()
        };
        fs::write(fixture.dir.path().join("other/secret"), text).expect("write");
        git(&["add", "secret"]);
        git(&["commit", "-q", "-m", "the secret is wanted after all"]);
        git(&["push", "-q", "origin", branch]);

        let plan = catch_up(&fixture, How::Merge);

        assert!(
            matches!(plan.push, Push::To { .. }),
            "{place}: {:?} {:?}",
            plan.skip,
            plan.push
        );
    }
}

#[test]
fn without_a_reflog_of_the_upstream_of_the_base_nothing_is_held_back() {
    let fixture = removed_from_parent();
    fixture.git(&["fetch", "-q"]);
    fixture.git(&[
        "reflog",
        "expire",
        "--expire=all",
        "refs/remotes/origin/parent",
    ]);

    assert_pushed(&fixture, How::Merge);
}
