//! `catchup --all`: which branches are worked on, in which order and where, and that nothing is
//! lost, or published, on the way.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    AllSession, Branch, Excluded, LeftAlone, Outcome, Place, Push, Pushed, Request, Restored,
    Runner, Skip, remove_left_worktrees,
};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

#[derive(Clone, Copy, Default)]
struct How {
    push: bool,
    /// `Some` rebases, with whether the push may force.
    rebase: Option<bool>,
    dry_run: bool,
}

const MERGE: How = How {
    push: false,
    rebase: None,
    dry_run: false,
};
const REBASE: How = How {
    rebase: Some(false),
    ..MERGE
};
const DRY: How = How {
    dry_run: true,
    ..MERGE
};

/// What a run said of one branch.
#[derive(Debug)]
struct Said {
    name: String,
    place: Option<Place>,
    skip: Option<Skip>,
    push: Push,
    /// The name of each step, and how many commits it replays.
    steps: Vec<(String, Option<usize>)>,
    /// The subjects of the commits that are, or would be, left out.
    left_out: Vec<String>,
    outcome: Option<Outcome>,
    kept: Option<PathBuf>,
}

impl Said {
    fn of(branch: &Branch) -> Self {
        let plan = &branch.plan;
        Self {
            name: branch.name.clone(),
            place: branch.place.clone(),
            skip: plan.skip.clone(),
            push: plan.push.clone(),
            steps: plan
                .steps
                .iter()
                .map(|step| {
                    let replayed = step.rebase.as_ref().map(|replay| replay.commits.len());
                    (step.name.clone(), replayed)
                })
                .collect(),
            left_out: plan.left_out.iter().map(|c| c.subject.clone()).collect(),
            outcome: branch.outcome.clone(),
            kept: branch.kept.clone(),
        }
    }
}

struct Ran {
    branches: Vec<Said>,
    left_alone: Vec<LeftAlone>,
}

impl Ran {
    fn names(&self) -> Vec<&str> {
        self.branches.iter().map(|b| b.name.as_str()).collect()
    }

    fn of(&self, name: &str) -> &Said {
        let found = self.branches.iter().find(|b| b.name == name);
        found.unwrap_or_else(|| panic!("{name} is not among {:?}", self.names()))
    }

    fn skip(&self, name: &str) -> &Skip {
        let branch = self.of(name);
        let skip = branch.skip.as_ref();
        skip.unwrap_or_else(|| panic!("{name} was not skipped: {branch:?}"))
    }

    fn done(&self, name: &str) -> &Pushed {
        let branch = self.of(name);
        assert_eq!(branch.skip, None, "{name}");
        match &branch.outcome {
            Some(Outcome::Done { pushed, .. }) => pushed,
            other => panic!("{name}: {other:?}"),
        }
    }

    fn left(&self, name: &str) -> Excluded {
        let found = self.left_alone.iter().find(|one| one.name == name);
        found
            .unwrap_or_else(|| panic!("{name} is not left alone"))
            .why
    }
}

fn run_stopping(fixture: &Fixture, how: How, stop: &dyn Fn() -> bool) -> Ran {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = AllSession::start(&repo).expect("start");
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
    if !how.dry_run {
        remove_left_worktrees(&repo).expect("left worktrees");
    }
    let recorded = session
        .record(&repo, &branches, how.dry_run)
        .expect("record");
    let mut show = |_: &str| {};
    let mut runner = Runner {
        at_terminal: false,
        stop,
        show: &mut show,
    };
    let mut done = Vec::new();
    recorded
        .run(
            &repo,
            &branches,
            &request,
            how.rebase,
            (!how.dry_run).then_some(&mut runner),
            &mut |branch| done.push(Said::of(branch)),
        )
        .expect("run");
    Ran {
        branches: done,
        left_alone: recorded.left_alone().to_vec(),
    }
}

fn run(fixture: &Fixture, how: How) -> Ran {
    run_stopping(fixture, how, &|| false)
}

fn rev(fixture: &Fixture, name: &str) -> String {
    fixture.git(&["rev-parse", name])
}

fn on_remote(fixture: &Fixture, name: &str) -> String {
    fixture.git_in(&fixture.remote, &["rev-parse", name])
}

fn has(fixture: &Fixture, branch: &str, ancestor: &str) -> bool {
    let base = fixture.git(&["merge-base", branch, ancestor]);
    base == rev(fixture, ancestor)
}

/// The subjects of `range`, newest first.
fn subjects(fixture: &Fixture, range: &str) -> Vec<String> {
    let printed = fixture.git(&["log", "--format=%s", range]);
    printed.lines().map(str::to_string).collect()
}

/// The branches and where they are, `HEAD`, the changes and the worktrees.
fn state(fixture: &Fixture) -> String {
    [
        fixture.git(&["for-each-ref", "refs/heads"]),
        fixture.git(&["symbolic-ref", "-q", "HEAD"]),
        fixture.git(&["status", "--porcelain"]),
        fixture.git(&["worktree", "list"]),
    ]
    .join("\n")
}

fn temporary_folder(fixture: &Fixture) -> PathBuf {
    fixture.work.join(".git/workpot-git-catchup-worktrees")
}

/// Nothing is left of temporary worktrees.
fn assert_no_temporary(fixture: &Fixture) {
    let listed = fixture.git(&["worktree", "list"]);
    assert!(!listed.contains("workpot-git-catchup"), "{listed}");
    let runs: Vec<_> = fs::read_dir(temporary_folder(fixture))
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.path().is_dir())
        .collect();
    assert!(runs.is_empty(), "{runs:?}");
}

fn on_branch(fixture: &Fixture, name: &str, from: &str, file: &str) {
    fixture.git(&["switch", "-q", "-c", name, from]);
    fixture.commit(file);
    fixture.git(&["push", "-q", "-u", "origin", name]);
    fixture.git(&["switch", "-q", "main"]);
}

/// Somebody else pushes a change of `file` to `main`.
fn main_moves(fixture: &Fixture, file: &str, text: &str) {
    let root = fixture.dir.path();
    let other = root.join("other");
    if !other.exists() {
        fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    }
    fixture.git_in(&other, &["pull", "-q", "--ff-only"]);
    fs::write(other.join(file), text).expect("write");
    fixture.git_in(&other, &["add", "--", file]);
    fixture.git_in(&other, &["commit", "-q", "-m", file]);
    fixture.git_in(&other, &["push", "-q", "origin", "main"]);
}

/// The host squashes `branch` into `main` and deletes it.
fn squash_on_host(fixture: &Fixture, branch: &str) {
    main_moves(fixture, "unrelated-to-the-squash", "u");
    let other = fixture.dir.path().join("other");
    fixture.git_in(&other, &["fetch", "-q"]);
    fixture.git_in(
        &other,
        &["merge", "-q", "--squash", &format!("origin/{branch}")],
    );
    fixture.git_in(&other, &["commit", "-q", "-m", "squashed"]);
    fixture.git_in(&other, &["push", "-q", "origin", "main"]);
    fixture.git_in(&other, &["push", "-q", "origin", &format!(":{branch}")]);
}

/// `one`, `two` on it and `three` on that, pushed; `main` is checked out and has moved on.
fn stack() -> Fixture {
    let fixture = fixture();
    on_branch(&fixture, "one", "main", "1");
    on_branch(&fixture, "two", "one", "2");
    on_branch(&fixture, "three", "two", "3");
    main_moves(&fixture, "base", "b");
    fixture
}

fn hook(fixture: &Fixture, name: &str, body: &str) {
    let path = fixture.work.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().expect("folder")).expect("hooks");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn worktree(fixture: &Fixture, folder: &str, branch: &str) -> PathBuf {
    let path = fixture.dir.path().join(folder);
    let text = path.to_str().expect("UTF-8");
    fixture.git(&["worktree", "add", "-q", text, branch]);
    fs::canonicalize(path).expect("path")
}

#[test]
fn a_stack_of_three_is_caught_up_from_the_bottom() {
    let fixture = stack();

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.names(), ["one", "two", "three"]);
    for (name, base) in [("one", "origin/main"), ("two", "one"), ("three", "two")] {
        ran.done(name);
        assert_eq!(ran.of(name).place, Some(Place::Temporary));
        assert_eq!(ran.of(name).steps, [(base.to_string(), None)]);
        assert!(has(&fixture, name, base), "{name}");
    }
    assert_eq!(ran.left("main"), Excluded::Protected);
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert_no_temporary(&fixture);
}

#[test]
fn a_dry_run_takes_the_same_decisions_and_changes_nothing() {
    for how in [MERGE, REBASE] {
        let fixture = stack();
        // Conflicts with the child only after the parent has the new `main`.
        fixture.git(&["switch", "-q", "three"]);
        fixture.commit("late");
        fixture.git(&["switch", "-q", "main"]);
        let before = state(&fixture);

        let planned = run(
            &fixture,
            How {
                dry_run: true,
                ..how
            },
        );

        assert_eq!(state(&fixture), before);
        assert!(!temporary_folder(&fixture).exists());
        let ran = run(&fixture, how);
        assert_eq!(planned.names(), ran.names());
        for name in ran.names() {
            let (planned, ran) = (planned.of(name), ran.of(name));
            assert_eq!(planned.skip, ran.skip, "{name}");
            assert_eq!(planned.left_out, ran.left_out, "{name}");
            let replayed = |said: &Said| -> Vec<Option<usize>> {
                said.steps.iter().map(|step| step.1).collect()
            };
            assert_eq!(replayed(planned), replayed(ran), "{name}");
        }
    }
}

#[test]
fn a_dry_run_sees_a_conflict_that_comes_from_a_parent_that_would_move() {
    let fixture = fixture();
    on_branch(&fixture, "parent", "main", "p");
    on_branch(&fixture, "child", "parent", "clash");
    main_moves(&fixture, "clash", "theirs");

    let planned = run(&fixture, DRY);
    let ran = run(&fixture, MERGE);

    assert!(matches!(planned.skip("child"), Skip::Conflict { .. }));
    assert_eq!(planned.skip("child"), ran.skip("child"));
    ran.done("parent");
}

#[test]
fn a_rebased_parent_leaves_only_their_own_commits_to_its_children() {
    let fixture = stack();

    let ran = run(&fixture, REBASE);

    for name in ["one", "two", "three"] {
        ran.done(name);
    }
    assert_eq!(subjects(&fixture, "origin/main..three"), ["3", "2", "1"]);
    assert_eq!(subjects(&fixture, "two..three"), ["3"]);
    assert_eq!(subjects(&fixture, "one..two"), ["2"]);
    assert_eq!(ran.of("two").left_out, ["1"]);
    assert_eq!(ran.of("three").left_out, ["1", "2"]);
    assert_no_temporary(&fixture);
}

#[test]
fn a_squashed_parent_and_a_parent_rebased_in_the_same_run() {
    let fixture = stack();
    squash_on_host(&fixture, "one");

    let ran = run(&fixture, REBASE);

    assert_eq!(ran.left("one"), Excluded::Finished);
    ran.done("two");
    ran.done("three");
    assert_eq!(subjects(&fixture, "origin/main..two"), ["2"]);
    assert_eq!(subjects(&fixture, "origin/main..three"), ["3", "2"]);
    assert_eq!(subjects(&fixture, "two..three"), ["3"]);
}

#[test]
fn a_conflict_in_the_middle_of_a_stack_skips_what_is_built_on_it() {
    for how in [MERGE, REBASE] {
        let fixture = fixture();
        on_branch(&fixture, "one", "main", "1");
        on_branch(&fixture, "two", "one", "clash");
        on_branch(&fixture, "three", "two", "3");
        on_branch(&fixture, "beside", "main", "4");
        main_moves(&fixture, "clash", "theirs");
        let (two, three) = (rev(&fixture, "two"), rev(&fixture, "three"));

        let ran = run(&fixture, how);

        ran.done("one");
        ran.done("beside");
        if how.rebase.is_none() {
            assert!(matches!(ran.skip("two"), Skip::Conflict { .. }));
        } else {
            let outcome = &ran.of("two").outcome;
            assert!(matches!(outcome, Some(Outcome::Failed(_))), "{outcome:?}");
        }
        assert_eq!(ran.skip("three"), &Skip::BuiltOn(vec!["two".to_string()]));
        assert_eq!(rev(&fixture, "two"), two);
        assert_eq!(rev(&fixture, "three"), three);
        assert_no_temporary(&fixture);
    }
}

#[test]
fn a_joined_base_is_caught_up_first() {
    let fixture = fixture();
    on_branch(&fixture, "aaa", "main", "a");
    on_branch(&fixture, "zzz", "main", "z");
    fixture.git(&["switch", "-q", "aaa"]);
    fixture.git(&["merge", "-q", "--no-ff", "-m", "join", "zzz"]);
    fixture.git(&["switch", "-q", "main"]);
    main_moves(&fixture, "base", "b");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.names(), ["zzz", "aaa"]);
    ran.done("aaa");
    assert!(has(&fixture, "aaa", "zzz"));
    assert!(has(&fixture, "aaa", "origin/main"));
}

#[test]
fn branches_that_were_merged_into_each_other_are_skipped() {
    let fixture = fixture();
    on_branch(&fixture, "left", "main", "l");
    on_branch(&fixture, "right", "main", "r");
    let (left, right) = (rev(&fixture, "left"), rev(&fixture, "right"));
    fixture.git(&["switch", "-q", "left"]);
    fixture.git(&["merge", "-q", "--no-ff", "-m", "right into left", &right]);
    fixture.git(&["switch", "-q", "right"]);
    fixture.git(&["merge", "-q", "--no-ff", "-m", "left into right", &left]);
    fixture.git(&["config", "--add", "branch.left.base", "right"]);
    fixture.git(&["config", "--add", "branch.right.base", "left"]);
    fixture.git(&["switch", "-q", "-c", "above", "left"]);
    fixture.commit("on-top");
    fixture.git(&["config", "branch.above.base", "left"]);
    fixture.git(&["switch", "-q", "main"]);
    main_moves(&fixture, "base", "b");
    let before = state(&fixture);

    let ran = run(&fixture, MERGE);

    let both = vec!["left".to_string(), "right".to_string()];
    assert_eq!(ran.skip("left"), &Skip::EachOthersBase(both.clone()));
    assert_eq!(ran.skip("right"), &Skip::EachOthersBase(both));
    assert!(matches!(ran.skip("above"), Skip::BuiltOn(_)));
    assert_eq!(state(&fixture), before);
}

#[test]
fn branches_without_work_of_the_user_are_left_alone() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "review", "main"]);
    fixture.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--author",
        "Other <other@example.com>",
        "-m",
        "theirs",
    ]);
    fixture.git(&["push", "-q", "-u", "origin", "review"]);
    fixture.git(&["switch", "-q", "-c", "mine", "main"]);
    fixture.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--author",
        "T <Test@Example.COM>",
        "-m",
        "mine",
    ]);
    fixture.git(&["switch", "-q", "-c", "mapped", "main"]);
    fixture.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--author",
        "T <old@example.com>",
        "-m",
        "old",
    ]);
    fs::write(
        fixture.dir.path().join("mailmap"),
        "<test@example.com> <old@example.com>\n",
    )
    .expect("write");
    let mailmap = fixture.dir.path().join("mailmap");
    fixture.git(&["config", "mailmap.file", mailmap.to_str().expect("UTF-8")]);
    fixture.git(&["branch", "empty", "main"]);
    fixture.git(&["switch", "-q", "main"]);
    main_moves(&fixture, "base", "b");
    let review = rev(&fixture, "review");

    let ran = run(
        &fixture,
        How {
            push: true,
            ..MERGE
        },
    );

    assert_eq!(ran.left("review"), Excluded::Others);
    assert_eq!(ran.left("empty"), Excluded::NoWork);
    assert_eq!(ran.names(), ["mapped", "mine"]);
    assert_eq!(rev(&fixture, "review"), review);
    assert_eq!(on_remote(&fixture, "review"), review);
}

#[test]
fn a_merge_of_the_user_does_not_make_a_branch_of_others_theirs() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "review", "main"]);
    fixture.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--author",
        "Other <other@example.com>",
        "-m",
        "theirs",
    ]);
    main_moves(&fixture, "base", "b");
    fixture.git(&["fetch", "-q"]);
    fixture.git(&["merge", "-q", "-m", "caught up", "origin/main"]);
    fixture.git(&["switch", "-q", "main"]);

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.left("review"), Excluded::Others);
}

#[test]
fn the_current_branch_is_worked_on_in_place_and_skipped_with_changes() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "one"]);
    fs::write(fixture.work.join("1"), "changed").expect("write");
    let before = state(&fixture);

    let ran = run(&fixture, MERGE);

    assert!(matches!(ran.skip("one"), Skip::Changed { .. }));
    assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
    assert!(matches!(ran.skip("three"), Skip::BuiltOn(_)));
    assert_eq!(state(&fixture), before);

    fixture.git(&["checkout", "-q", "--", "1"]);
    let ran = run(&fixture, MERGE);

    assert_eq!(ran.of("one").place, Some(Place::Current));
    ran.done("one");
    ran.done("two");
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), "refs/heads/one");
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert!(has(&fixture, "HEAD", "origin/main"));
}

#[test]
fn a_branch_with_a_clean_worktree_is_worked_on_there() {
    let fixture = stack();
    let folder = worktree(&fixture, "wt", "one");

    let ran = run(&fixture, MERGE);

    ran.done("one");
    assert_eq!(ran.of("one").place, Some(Place::Worktree(folder.clone())));
    assert!(folder.join("base").exists(), "the files are updated");
    assert_eq!(fixture.git_in(&folder, &["status", "--porcelain"]), "");
    assert!(fixture.git(&["worktree", "list"]).contains("wt"));
}

#[test]
fn a_worktree_with_changes_or_an_operation_locked_or_missing_is_left() {
    let fixture = fixture();
    for name in ["changed", "locked", "missing", "rebasing", "bisecting"] {
        on_branch(&fixture, name, "main", name);
    }
    let changed = worktree(&fixture, "wt-changed", "changed");
    fs::write(changed.join("changed"), "new").expect("write");
    let locked = worktree(&fixture, "wt-locked", "locked");
    fixture.git(&["worktree", "lock", locked.to_str().expect("UTF-8")]);
    let missing = worktree(&fixture, "wt-missing", "missing");
    fs::remove_dir_all(&missing).expect("remove");
    // An interactive rebase that stopped.
    let rebasing = worktree(&fixture, "wt-rebasing", "rebasing");
    fixture.git_in(
        &rebasing,
        &[
            "-c",
            "sequence.editor=sed -i.bak s/^pick/edit/",
            "rebase",
            "-q",
            "-i",
            "HEAD~1",
        ],
    );
    let bisecting = worktree(&fixture, "wt-bisecting", "bisecting");
    fixture.git_in(&bisecting, &["bisect", "start"]);
    fixture.git_in(&bisecting, &["bisect", "bad"]);
    main_moves(&fixture, "base", "b");
    let tips = fixture.git(&["for-each-ref", "refs/heads/[!m]*"]);

    let ran = run(&fixture, MERGE);

    assert!(matches!(ran.skip("changed"), Skip::Changed { .. }));
    assert_eq!(ran.skip("locked"), &Skip::Locked(locked));
    assert_eq!(ran.skip("missing"), &Skip::Missing(missing));
    assert_eq!(ran.skip("rebasing"), &Skip::Elsewhere(rebasing));
    // A bisect that has not checked out anything yet stays on the branch.
    assert_eq!(ran.skip("bisecting"), &Skip::InProgress("bisect"));
    assert_eq!(fixture.git(&["for-each-ref", "refs/heads/[!m]*"]), tips);
    assert_eq!(
        fs::read_to_string(changed.join("changed")).expect("read"),
        "new"
    );
}

#[test]
fn a_detached_head_is_no_hindrance() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "--detach", "main"]);
    let head = rev(&fixture, "HEAD");

    let ran = run(&fixture, MERGE);

    ran.done("three");
    assert_eq!(rev(&fixture, "HEAD"), head);
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_repository_with_submodules_gets_no_temporary_worktree() {
    let fixture = fixture();
    on_branch(&fixture, "plain", "main", "p");
    fixture.git(&["switch", "-q", "-c", "here", "main"]);
    fixture.commit("h");
    main_moves(
        &fixture,
        ".gitmodules",
        "[submodule \"x\"]\n\tpath = x\n\turl = ../x\n",
    );
    let plain = rev(&fixture, "plain");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("plain"), &Skip::Submodules);
    ran.done("here");
    assert_eq!(rev(&fixture, "plain"), plain);
    assert_no_temporary(&fixture);
}

#[test]
fn hooks_that_a_temporary_worktree_would_not_have_skip_the_branch() {
    let fixture = fixture();
    on_branch(&fixture, "feat", "main", "f");
    main_moves(&fixture, "base", "b");
    fixture.git(&["config", "core.hooksPath", "tools/hooks"]);
    let hooks = fixture.work.join("tools/hooks");
    fs::create_dir_all(&hooks).expect("folder");
    fs::write(hooks.join("pre-merge-commit"), "#!/bin/sh\nexit 1\n").expect("write");
    fs::set_permissions(
        hooks.join("pre-merge-commit"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    let feat = rev(&fixture, "feat");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("feat"), &Skip::Hooks(PathBuf::from("tools/hooks")));
    assert_eq!(rev(&fixture, "feat"), feat);
}

#[test]
fn hooks_run_in_a_temporary_worktree_and_a_failure_is_undone() {
    for name in ["pre-merge-commit", "post-checkout"] {
        let fixture = fixture();
        on_branch(&fixture, "feat", "main", "f");
        main_moves(&fixture, "base", "b");
        // A hook that needs a file which is not tracked.
        hook(&fixture, name, "test -f .env");
        let feat = rev(&fixture, "feat");

        let ran = run(&fixture, MERGE);

        let said = ran.of("feat");
        if name == "post-checkout" {
            assert!(matches!(said.skip, Some(Skip::NoWorktree(_))), "{said:?}");
        } else {
            let Some(Outcome::Failed(failure)) = &said.outcome else {
                panic!("{said:?}");
            };
            let restored = Restored::AtStart {
                changed: Vec::new(),
            };
            assert_eq!(failure.restored, restored);
        }
        assert_eq!(rev(&fixture, "feat"), feat);
        assert_eq!(said.kept, None);
        assert_no_temporary(&fixture);
    }
}

#[test]
fn a_temporary_worktree_is_only_readable_by_its_owner() {
    let fixture = stack();
    let seen = fixture.dir.path().join("seen");
    hook(
        &fixture,
        "pre-merge-commit",
        &format!("ls -ld \"$PWD/../..\" > '{}'", seen.display()),
    );

    run(&fixture, MERGE).done("one");

    let seen = fs::read_to_string(seen).expect("read");
    assert!(seen.starts_with("drwx------"), "{seen}");
}

#[test]
fn a_sparse_checkout_stays_sparse_in_a_temporary_worktree() {
    let fixture = fixture();
    fs::create_dir_all(fixture.work.join("big")).expect("folder");
    fs::write(fixture.work.join("big/file"), "x").expect("write");
    fixture.git(&["add", "big"]);
    fixture.git(&["commit", "-q", "-m", "big"]);
    fixture.git(&["push", "-q", "origin", "main"]);
    on_branch(&fixture, "feat", "main", "f");
    fixture.git(&["sparse-checkout", "set", "nothing"]);
    main_moves(&fixture, "base", "b");

    let ran = run(&fixture, MERGE);

    ran.done("feat");
    assert!(has(&fixture, "feat", "origin/main"));
    assert_no_temporary(&fixture);
}

#[test]
fn a_wish_to_stop_takes_the_branch_back_removes_its_worktree_and_skips_the_rest() {
    let fixture = stack();
    let marker = fixture.dir.path().join("merged");
    hook(
        &fixture,
        "post-merge",
        &format!("touch '{}'", marker.display()),
    );
    let tips = fixture.git(&["for-each-ref", "refs/heads"]);

    let ran = run_stopping(&fixture, MERGE, &|| marker.exists());

    let Some(Outcome::Failed(failure)) = &ran.of("one").outcome else {
        panic!("{:?}", ran.of("one"));
    };
    assert_eq!(failure.why, "stopped");
    assert_eq!(ran.skip("two"), &Skip::Stopped);
    assert_eq!(ran.skip("three"), &Skip::Stopped);
    assert_eq!(fixture.git(&["for-each-ref", "refs/heads"]), tips);
    assert_no_temporary(&fixture);
}

#[test]
fn a_branch_that_moves_during_the_run_is_left() {
    let fixture = stack();
    let moved = Cell::new(false);

    let ran = run_stopping(&fixture, MERGE, &|| {
        if !moved.replace(true) {
            fixture.git(&["branch", "-f", "two", "main"]);
        }
        false
    });

    assert_eq!(ran.skip("two"), &Skip::Moved("two".to_string()));
    assert_eq!(rev(&fixture, "two"), rev(&fixture, "main"));
    assert!(matches!(ran.skip("three"), Skip::BuiltOn(_)));
}

/// A temporary worktree of a run that died, as it was left in the middle of a merge or not.
fn left_behind(fixture: &Fixture, busy: bool) -> PathBuf {
    let root = temporary_folder(fixture);
    let dead = root.join("run-dead");
    fs::create_dir_all(&dead).expect("folder");
    let path = dead.join("catchup-1-1");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        path.to_str().expect("UTF-8"),
        "one",
    ]);
    if busy {
        fs::write(dead.join("catchup-1-1.busy"), "").expect("write");
    }
    fs::canonicalize(path).expect("path")
}

#[test]
fn a_temporary_worktree_that_a_crash_left_is_removed() {
    for busy in [false, true] {
        let fixture = stack();
        let left = left_behind(&fixture, busy);
        // Ignored files are removed with the worktree.
        fs::write(fixture.work.join(".git/info/exclude"), "*.ign\n").expect("exclude");
        fs::write(left.join("x.ign"), "x").expect("write");

        let planned = run(&fixture, DRY);
        assert!(left.exists(), "a dry run removes nothing");
        assert_eq!(planned.of("one").place, Some(Place::Temporary));

        let ran = run(&fixture, MERGE);

        ran.done("one");
        assert!(!left.exists());
        assert_no_temporary(&fixture);
    }
}

#[test]
fn a_busy_worktree_that_was_left_stays_when_it_has_changes_or_is_on_no_branch() {
    for change in ["edited", "new file", "staged", "detached"] {
        let fixture = stack();
        let left = left_behind(&fixture, true);
        match change {
            "edited" => fs::write(left.join("1"), "of the user").expect("write"),
            "detached" => {
                fixture.git_in(&left, &["switch", "-q", "--detach"]);
            }
            _ => fs::write(left.join("work"), "of the user").expect("write"),
        }
        if change == "staged" {
            fixture.git_in(&left, &["add", "work"]);
        }
        let before = fixture.git_in(&left, &["status", "--porcelain"]);

        for how in [DRY, MERGE] {
            let ran = run(&fixture, how);

            // A detached one does not have `one`, which is caught up in a new one.
            if change != "detached" {
                assert_eq!(ran.skip("one"), &Skip::Elsewhere(left.clone()), "{change}");
                assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
            }
            assert!(left.exists(), "{change}");
            assert_eq!(fixture.git_in(&left, &["status", "--porcelain"]), before);
        }
        let repo = Repo::discover(&fixture.work).expect("repo");
        assert_eq!(remove_left_worktrees(&repo).expect("left"), [left]);
    }
}

#[test]
fn a_folder_that_git_never_registered_goes_only_with_nothing_of_anybody_in_it() {
    for (holds, goes) in [("nothing", true), (".git", true), ("work", false)] {
        let fixture = stack();
        let run_folder = temporary_folder(&fixture).join("run-dead");
        let folder = run_folder.join("catchup-1-1");
        fs::create_dir_all(&folder).expect("folder");
        fs::write(run_folder.join("catchup-1-1.busy"), "").expect("write");
        if holds != "nothing" {
            fs::write(folder.join(holds), "text").expect("write");
        }
        let repo = Repo::discover(&fixture.work).expect("repo");

        let kept = remove_left_worktrees(&repo).expect("left");

        assert_eq!(folder.exists(), !goes, "{holds}");
        assert_eq!(kept.len(), usize::from(!goes), "{holds}: {kept:?}");
    }
}

#[test]
fn a_left_worktree_that_holds_something_stays() {
    let fixture = stack();
    let left = left_behind(&fixture, false);
    fs::write(left.join("work"), "of the user").expect("write");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::Elsewhere(left.clone()));
    assert_eq!(
        fs::read_to_string(left.join("work")).expect("read"),
        "of the user"
    );
}

#[test]
fn a_left_worktree_that_is_marked_as_kept_stays_although_nothing_shows_why() {
    let fixture = stack();
    let left = left_behind(&fixture, true);
    fs::write(left.parent().expect("run").join("catchup-1-1.keep"), "").expect("write");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::Elsewhere(left.clone()));
    assert!(left.exists());
}

#[test]
fn the_worktree_of_a_run_that_is_going_and_those_of_the_user_stay() {
    let fixture = stack();
    let going = left_behind(&fixture, true);
    let lock = fs::File::create(going.parent().expect("run").join("lock")).expect("lock");
    lock.try_lock().expect("locked");
    let mine = worktree(&fixture, "wt", "two");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::Elsewhere(going.clone()));
    assert!(going.exists());
    assert!(mine.exists());
}

#[test]
fn one_run_over_all_branches_at_a_time() {
    let fixture = stack();
    let repo = Repo::discover(&fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let record = |dry_run| {
        AllSession::start(&repo)
            .expect("start")
            .record(&repo, &branches, dry_run)
    };
    let going = record(false).expect("record");

    let second = record(false).err().expect("refused").to_string();

    assert!(second.contains("another"), "{second}");
    record(true).expect("a dry run is no run");
    drop(going);
    record(false).expect("record");
}

#[test]
fn each_branch_is_pushed_to_its_own_upstream() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "-c", "local-only", "main"]);
    fixture.commit("l");
    fixture.git(&["switch", "-q", "main"]);

    let ran = run(
        &fixture,
        How {
            push: true,
            ..MERGE
        },
    );

    for name in ["one", "two", "three"] {
        assert_eq!(ran.done(name), &Pushed::Done, "{name}");
        assert_eq!(on_remote(&fixture, name), rev(&fixture, name));
    }
    assert_eq!(ran.of("local-only").push, Push::NoUpstream);
    assert_eq!(
        fixture.git_in(&fixture.remote, &["branch", "--list", "local-only"]),
        ""
    );
}

#[test]
fn a_rebased_stack_is_pushed_with_lease() {
    let fixture = stack();
    let how = How {
        push: true,
        rebase: Some(true),
        dry_run: false,
    };

    let ran = run(&fixture, how);

    for name in ["one", "two", "three"] {
        assert_eq!(ran.done(name), &Pushed::Done, "{name}");
        assert_eq!(on_remote(&fixture, name), rev(&fixture, name));
    }
}

#[test]
fn a_rebase_that_needs_the_lease_changes_neither_the_branch_nor_its_children() {
    let fixture = stack();
    let tips = fixture.git(&["for-each-ref", "refs/heads"]);

    let ran = run(
        &fixture,
        How {
            push: true,
            ..REBASE
        },
    );

    assert!(matches!(ran.skip("one"), Skip::NeedsLease { .. }));
    assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
    assert_eq!(fixture.git(&["for-each-ref", "refs/heads"]), tips);
}

#[test]
fn what_is_built_on_a_branch_that_is_not_pushed_is_not_pushed() {
    let fixture = stack();
    hook(
        &fixture,
        "pre-push",
        "read ref rest; test \"$ref\" != refs/heads/one",
    );
    let remote = fixture.git_in(&fixture.remote, &["for-each-ref"]);

    let ran = run(
        &fixture,
        How {
            push: true,
            ..MERGE
        },
    );

    assert!(matches!(ran.done("one"), Pushed::Failed(_)));
    for name in ["two", "three"] {
        assert_eq!(ran.done(name), &Pushed::Not, "{name}");
        let push = &ran.of(name).push;
        assert!(matches!(push, Push::Held { .. }), "{push:?}");
    }
    let now = fixture.git_in(
        &fixture.remote,
        &["for-each-ref", "refs/heads/o*", "refs/heads/t*"],
    );
    assert!(remote.contains(&now), "{now}");
}

/// Git that a killed run had started holds the busy file of its worktree.
fn still_writing(path: &std::path::Path) -> fs::File {
    let mut busy = path.as_os_str().to_os_string();
    busy.push(".busy");
    let file = fs::File::open(busy).expect("busy");
    file.lock_shared().expect("locked");
    file
}

#[test]
fn a_worktree_that_git_still_works_in_after_its_run_died_is_left_alone() {
    for rebasing in [false, true] {
        let fixture = stack();
        let left = left_behind(&fixture, true);
        if rebasing {
            // As a rebase that is at work: the worktree is not on the branch then.
            fixture.git_in(
                &left,
                &[
                    "-c",
                    "sequence.editor=sed -i.bak s/^pick/edit/",
                    "rebase",
                    "-q",
                    "-i",
                    "HEAD~1",
                ],
            );
        }
        let git = still_writing(&left);
        let before = state(&fixture);

        for how in [DRY, MERGE] {
            let ran = run(&fixture, how);

            assert_eq!(ran.skip("one"), &Skip::AtWork(left.clone()), "{rebasing}");
            assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
            assert!(left.exists());
        }
        assert_eq!(state(&fixture), before);
        drop(git);

        let ran = run(&fixture, MERGE);

        // A rebase that stopped is on no branch: it stays, for the user to look at.
        if rebasing {
            assert_eq!(ran.skip("one"), &Skip::Elsewhere(left.clone()));
            assert!(left.exists());
        } else {
            ran.done("one");
            assert!(!left.exists());
            assert_no_temporary(&fixture);
        }
    }
}

#[test]
fn a_branch_that_git_takes_for_an_option_or_shares_with_a_tag() {
    let fixture = fixture();
    on_branch(&fixture, "feat", "main", "f");
    main_moves(&fixture, "base", "b");
    // Porcelain refuses such a name; `git worktree add` checks out a commit for it.
    fixture.git(&["update-ref", "refs/heads/-x", "feat"]);
    fixture.git(&["config", "branch.-x.base", "main"]);
    fixture.git(&["tag", "feat", "main"]);
    let odd = rev(&fixture, "refs/heads/-x");

    let ran = run(&fixture, MERGE);

    ran.done("feat");
    assert!(has(&fixture, "refs/heads/feat", "origin/main"));
    assert!(
        matches!(ran.skip("-x"), Skip::NoWorktree(_)),
        "{:?}",
        ran.of("-x")
    );
    assert_eq!(rev(&fixture, "refs/heads/-x"), odd);
    assert_eq!(ran.of("-x").kept, None);
    assert_no_temporary(&fixture);
}

#[test]
fn a_parent_that_somebody_else_moves_after_it_was_caught_up_leaves_its_child() {
    let fixture = stack();
    let two = rev(&fixture, "two");
    // The hook of the merge in `two` moves `one`, which is done, and `three`, which is not.
    hook(
        &fixture,
        "post-merge",
        "test \"$(git symbolic-ref --short HEAD)\" != one || git branch -q -f three main",
    );

    let ran = run(&fixture, MERGE);

    ran.done("one");
    ran.done("two");
    assert_eq!(ran.skip("three"), &Skip::Moved("three".to_string()));
    assert_eq!(rev(&fixture, "three"), rev(&fixture, "main"));
    assert_ne!(rev(&fixture, "two"), two);
}

#[test]
fn a_child_of_a_parent_that_moved_under_the_run_is_left() {
    let fixture = stack();
    on_branch(&fixture, "zed", "one", "z");
    let zed = rev(&fixture, "zed");
    // While `two` is caught up, somebody takes `one` away from where the run left it.
    hook(
        &fixture,
        "post-merge",
        "test \"$(git symbolic-ref --short HEAD)\" != two || git update-ref refs/heads/one main",
    );

    let ran = run(&fixture, MERGE);

    ran.done("one");
    ran.done("two");
    assert_eq!(ran.skip("zed"), &Skip::Moved("one".to_string()));
    assert_eq!(rev(&fixture, "zed"), zed);
}

#[test]
fn a_run_for_one_branch_that_is_at_work_keeps_that_branch() {
    let fixture = stack();
    on_branch(&fixture, "beside", "main", "4");
    fixture.git(&["switch", "-q", "one"]);
    let single =
        fs::File::create(fixture.work.join(".git/workpot-git-catchup.lock")).expect("lock");
    single.try_lock().expect("locked");
    let one = rev(&fixture, "one");

    let ran = run(&fixture, MERGE);

    ran.done("beside");
    let outcome = &ran.of("one").outcome;
    assert!(matches!(outcome, Some(Outcome::Stale(_))), "{outcome:?}");
    assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
    assert_eq!(rev(&fixture, "one"), one);
}

#[test]
fn a_run_again_after_one_that_was_stopped_between_two_pushes() {
    let fixture = stack();
    let how = How {
        push: true,
        rebase: Some(true),
        dry_run: false,
    };
    let first = on_remote(&fixture, "one");
    // Stops once `one` has been pushed.
    let ran = run_stopping(&fixture, how, &|| on_remote(&fixture, "one") != first);
    assert_eq!(ran.done("one"), &Pushed::Done);
    assert_eq!(ran.skip("two"), &Skip::Stopped);

    let ran = run(&fixture, how);

    for name in ["one", "two", "three"] {
        ran.done(name);
        assert_eq!(on_remote(&fixture, name), rev(&fixture, name), "{name}");
    }
    assert_eq!(subjects(&fixture, "origin/main..three"), ["3", "2", "1"]);
    assert_eq!(subjects(&fixture, "one..two"), ["2"]);
}

#[test]
fn a_worktree_is_kept_when_the_branch_cannot_be_taken_back() {
    let fixture = stack();
    hook(&fixture, "post-merge", "git checkout -q --detach");

    let ran = run(&fixture, MERGE);

    let said = ran.of("one");
    let Some(Outcome::Failed(failure)) = &said.outcome else {
        panic!("{said:?}");
    };
    assert!(
        matches!(failure.restored, Restored::Left { .. }),
        "{failure:?}"
    );
    let kept = said.kept.clone().expect("kept");
    assert!(kept.join("base").exists());
    assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));

    let repo = Repo::discover(&fixture.work).expect("repo");
    assert_eq!(
        remove_left_worktrees(&repo).expect("left"),
        std::slice::from_ref(&kept)
    );
    fs::remove_file(fixture.work.join(".git/hooks/post-merge")).expect("hook");
    run(&fixture, MERGE);
    assert!(kept.join("base").exists(), "the next run leaves it too");
}

#[test]
fn a_wish_to_stop_while_the_worktree_is_made() {
    let fixture = stack();
    let marker = fixture.dir.path().join("made");
    hook(
        &fixture,
        "post-checkout",
        &format!("touch '{}'", marker.display()),
    );
    let tips = fixture.git(&["for-each-ref", "refs/heads"]);

    let ran = run_stopping(&fixture, MERGE, &|| marker.exists());

    let Some(Outcome::Failed(failure)) = &ran.of("one").outcome else {
        panic!("{:?}", ran.of("one"));
    };
    assert_eq!(failure.why, "stopped");
    assert_eq!(ran.skip("two"), &Skip::Stopped);
    assert_eq!(fixture.git(&["for-each-ref", "refs/heads"]), tips);
    assert_no_temporary(&fixture);
}

#[test]
fn a_relative_hooks_folder_that_is_tracked_runs_in_a_temporary_worktree() {
    let fixture = fixture();
    let ran_in = fixture.dir.path().join("ran-in");
    let hooks = fixture.work.join("tools/hooks");
    fs::create_dir_all(&hooks).expect("folder");
    let script = hooks.join("pre-merge-commit");
    fs::write(
        &script,
        format!("#!/bin/sh\npwd > '{}'\n", ran_in.display()),
    )
    .expect("write");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    fixture.git(&["add", "tools"]);
    fixture.git(&["commit", "-q", "-m", "hooks"]);
    fixture.git(&["push", "-q", "origin", "main"]);
    on_branch(&fixture, "feat", "main", "f");
    fixture.git(&["config", "core.hooksPath", "./tools/hooks"]);
    main_moves(&fixture, "base", "b");

    run(&fixture, MERGE).done("feat");

    let ran_in = fs::read_to_string(ran_in).expect("the hook ran");
    assert!(ran_in.contains("workpot-git-catchup"), "{ran_in}");
}

#[test]
fn a_parent_that_was_only_on_the_remote_and_that_this_fetch_prunes() {
    let fixture = fixture();
    on_branch(&fixture, "parent", "main", "p");
    on_branch(&fixture, "child", "parent", "c");
    fixture.git(&["branch", "-q", "-D", "parent"]);
    squash_on_host(&fixture, "parent");

    let ran = run(&fixture, REBASE);

    ran.done("child");
    assert_eq!(subjects(&fixture, "origin/main..child"), ["c"]);
}

#[test]
fn a_child_of_the_remote_branch_of_a_parent_gets_what_this_run_pushed() {
    for rebase in [None, Some(true)] {
        let fixture = stack();
        fixture.git(&["config", "branch.two.base", "origin/one"]);
        let how = How {
            push: true,
            rebase,
            dry_run: false,
        };

        let ran = run(&fixture, how);

        assert_eq!(ran.done("one"), &Pushed::Done);
        ran.done("two");
        assert!(has(&fixture, "two", "one"), "{rebase:?}");
        assert!(has(&fixture, "two", "origin/main"), "{rebase:?}");
        if rebase.is_some() {
            assert_eq!(subjects(&fixture, "one..two"), ["2"]);
        }
    }
}

#[test]
fn submodules_that_are_only_known_from_the_git_directory() {
    let fixture = stack();
    let module = fixture.work.join(".git/modules/x");
    fs::create_dir_all(module).expect("folder");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::Submodules);
    assert_no_temporary(&fixture);
}

#[test]
fn settings_that_a_temporary_worktree_would_not_have_skip_the_branch() {
    let fixture = fixture();
    on_branch(&fixture, "feat", "main", "f");
    main_moves(&fixture, "base", "b");
    let other = fixture.dir.path().join("here-only");
    fs::write(&other, "[user]\n\temail = here@example.com\n").expect("write");
    // Matches the git directory of the main worktree, and no other.
    let git_dir = fs::canonicalize(fixture.work.join(".git")).expect("path");
    fixture.git(&[
        "config",
        &format!("includeIf.gitdir:{}.path", git_dir.display()),
        other.to_str().expect("UTF-8"),
    ]);
    fixture.git(&["config", "--add", "user.email", "test@example.com"]);
    let feat = rev(&fixture, "feat");

    let ran = run(&fixture, MERGE);

    assert!(
        matches!(ran.skip("feat"), Skip::NoWorktree(_)),
        "{:?}",
        ran.of("feat")
    );
    assert_eq!(rev(&fixture, "feat"), feat);
    assert_no_temporary(&fixture);
}

#[test]
fn settings_of_one_worktree_and_filters_in_a_temporary_worktree() {
    let fixture = fixture();
    fs::write(fixture.work.join(".gitattributes"), "*.txt filter=case\n").expect("write");
    fixture.git(&["config", "filter.case.clean", "tr A-Z a-z"]);
    fixture.git(&["config", "filter.case.smudge", "tr a-z A-Z"]);
    fixture.git(&["config", "filter.case.required", "true"]);
    fixture.git(&["add", ".gitattributes"]);
    fixture.git(&["commit", "-q", "-m", "attributes"]);
    fixture.git(&["push", "-q", "origin", "main"]);
    on_branch(&fixture, "feat", "main", "mine.txt");
    fixture.git(&["config", "extensions.worktreeConfig", "true"]);
    fixture.git(&["config", "--worktree", "workpot.test", "here"]);
    main_moves(&fixture, "theirs.txt", "text\n");

    let ran = run(&fixture, MERGE);

    ran.done("feat");
    assert_eq!(fixture.git(&["cat-file", "-p", "feat:theirs.txt"]), "text");
    assert_eq!(
        fixture.git(&["cat-file", "-p", "feat:mine.txt"]),
        "mine.txt"
    );
    let own = fixture.git(&["diff", "--name-only", "origin/main", "feat"]);
    assert_eq!(own, "mine.txt");
    assert_no_temporary(&fixture);
}

#[test]
fn a_bare_repository_with_linked_worktrees() {
    let fixture = stack();
    let root = fixture.dir.path().to_path_buf();
    fixture.git_in(&root, &["clone", "-q", "--bare", "work", "bare.git"]);
    let bare = root.join("bare.git");
    fixture.git_in(&bare, &["remote", "set-url", "origin", "../remote.git"]);
    fixture.git_in(
        &bare,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    fixture.git_in(&bare, &["fetch", "-q"]);
    fixture.git_in(&bare, &["remote", "set-head", "origin", "main"]);
    fixture.git_in(&bare, &["worktree", "add", "-q", "../of-one", "one"]);
    let linked = Fixture {
        work: root.join("of-one"),
        remote: fixture.remote.clone(),
        dir: fixture.dir,
    };

    let ran = run(&linked, MERGE);

    for name in ["one", "two", "three"] {
        ran.done(name);
    }
    assert_eq!(ran.of("one").place, Some(Place::Current));
    assert_eq!(ran.of("two").place, Some(Place::Temporary));
    assert!(has(&linked, "three", "origin/main"));
}

#[test]
fn a_ref_that_cannot_be_read_could_be_the_base_of_any_branch() {
    let fixture = stack();
    let gone = "1111111111111111111111111111111111111111\n";
    fs::write(fixture.work.join(".git/refs/heads/broken"), gone).expect("write");

    let ran = run(&fixture, MERGE);

    assert!(matches!(ran.skip("broken"), Skip::Unjudged(_)));
    // It could be a base of any of them, so none of them is moved.
    for name in ["two", "three"] {
        assert_eq!(ran.skip(name), &Skip::Ambiguous, "{name}");
    }
}

#[test]
fn the_current_worktree_in_the_middle_of_a_rebase() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "one"]);
    fixture.git(&[
        "-c",
        "sequence.editor=sed -i.bak s/^pick/edit/",
        "rebase",
        "-q",
        "-i",
        "HEAD~1",
    ]);
    let one = rev(&fixture, "one");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::InProgress("rebase"));
    assert!(matches!(ran.skip("two"), Skip::BuiltOn(_)));
    assert_eq!(rev(&fixture, "one"), one);
    assert!(fixture.work.join(".git/rebase-merge").exists());
}

#[test]
fn the_address_in_author_email_counts_as_the_users() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "as-author", "main"]);
    fixture.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--author",
        "T <author@example.com>",
        "-m",
        "mine",
    ]);
    fixture.git(&["switch", "-q", "main"]);
    assert_eq!(run(&fixture, DRY).left("as-author"), Excluded::Others);

    fixture.git(&["config", "author.email", "author@example.com"]);

    assert_eq!(run(&fixture, DRY).names(), ["as-author"]);
}

#[test]
fn a_current_worktree_without_commits_is_no_hindrance() {
    let fixture = stack();
    fixture.git(&["switch", "-q", "--orphan", "empty"]);

    let ran = run(&fixture, MERGE);

    ran.done("three");
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), "refs/heads/empty");
}

#[test]
fn the_checks_of_one_branch_hold_in_each_worktree() {
    let fixture = fixture();
    on_branch(&fixture, "ignored", "main", "i");
    on_branch(&fixture, "hidden", "main", "h");
    let folder = worktree(&fixture, "wt", "ignored");
    fs::write(fixture.work.join(".git/info/exclude"), "secret\n").expect("write");
    fs::write(folder.join("secret"), "mine").expect("write");
    fixture.git(&["switch", "-q", "hidden"]);
    fixture.git(&["update-index", "--assume-unchanged", "h"]);
    fs::write(fixture.work.join("h"), "mine").expect("write");
    main_moves(&fixture, "secret", "theirs");
    let tips = fixture.git(&["for-each-ref", "refs/heads"]);

    let ran = run(&fixture, MERGE);

    let skip = ran.skip("ignored");
    assert!(matches!(skip, Skip::InTheWay(_)), "{skip:?}");
    let skip = ran.skip("hidden");
    assert!(matches!(skip, Skip::Hidden(_)), "{skip:?}");
    assert_eq!(fixture.git(&["for-each-ref", "refs/heads"]), tips);
    assert_eq!(
        fs::read_to_string(folder.join("secret")).expect("read"),
        "mine"
    );
    assert_eq!(
        fs::read_to_string(fixture.work.join("h")).expect("read"),
        "mine"
    );
}

/// What is behind the link is somebody's folder, not what runs have left.
#[test]
fn a_link_in_place_of_the_temporary_worktrees_is_not_followed() {
    let fixture = stack();
    let precious = fixture.dir.path().join("precious");
    for folder in ["photos", "run-2024"] {
        fs::create_dir_all(precious.join(folder)).expect("folder");
        fs::write(precious.join(folder).join("keep"), "of the user").expect("write");
    }
    std::os::unix::fs::symlink(&precious, temporary_folder(&fixture)).expect("link");
    let repo = Repo::discover(&fixture.work).expect("repo");

    let refused = remove_left_worktrees(&repo)
        .expect_err("refused")
        .to_string();

    assert!(refused.contains("remove it"), "{refused}");
    let entries = |folder: &std::path::Path| fs::read_dir(folder).expect("read").count();
    assert_eq!(entries(&precious), 2, "nothing was added");
    for folder in ["photos", "run-2024"] {
        assert_eq!(entries(&precious.join(folder)), 1, "{folder}");
    }
}

#[test]
fn only_the_folders_of_runs_are_touched() {
    let fixture = stack();
    let root = temporary_folder(&fixture);
    let elsewhere = fixture.dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("folder");
    fs::create_dir_all(root.join("notes")).expect("folder");
    fs::create_dir_all(root.join("run-dead")).expect("folder");
    fs::write(root.join("run-dead/own"), "of the user").expect("write");
    std::os::unix::fs::symlink(&elsewhere, root.join("run-link")).expect("link");

    run(&fixture, MERGE).done("one");

    assert!(root.join("notes").is_dir());
    assert_eq!(fs::read_dir(root.join("notes")).expect("read").count(), 0);
    assert_eq!(fs::read_dir(&elsewhere).expect("read").count(), 0);
    assert!(root.join("run-link").symlink_metadata().is_ok());
    assert_eq!(
        fs::read_to_string(root.join("run-dead/own")).expect("read"),
        "of the user"
    );
}

#[test]
fn a_left_worktree_with_a_file_that_the_settings_hide_stays() {
    let fixture = stack();
    fixture.git(&["config", "status.showUntrackedFiles", "no"]);
    let left = left_behind(&fixture, false);
    fs::write(left.join("notes"), "of the user").expect("write");

    let ran = run(&fixture, MERGE);

    assert_eq!(ran.skip("one"), &Skip::Elsewhere(left.clone()));
    assert_eq!(
        fs::read_to_string(left.join("notes")).expect("read"),
        "of the user"
    );
}

#[test]
fn another_repository_where_a_worktree_was_is_not_touched() {
    let fixture = stack();
    let folder = worktree(&fixture, "wt", "one");
    fs::remove_dir_all(&folder).expect("remove");
    let root = fixture.dir.path();
    fixture.git_in(root, &["clone", "-q", "-b", "one", "work", "wt"]);
    let tip = fixture.git_in(&folder, &["rev-parse", "HEAD"]);

    let ran = run(&fixture, MERGE);

    let Skip::Unjudged(why) = ran.skip("one") else {
        panic!("{:?}", ran.of("one"));
    };
    assert!(why.contains("not a worktree of this repository"), "{why}");
    assert_eq!(fixture.git_in(&folder, &["rev-parse", "HEAD"]), tip);
}

/// Somebody else starts `theirs` on a branch of the user: the commits of the user in it are
/// those of the base, also after the base was rewritten.
#[test]
fn a_branch_of_somebody_else_on_a_branch_of_the_user_is_left_alone() {
    for amended in [false, true] {
        let fixture = fixture();
        on_branch(&fixture, "mine", "main", "m");
        fixture.git(&["switch", "-q", "-c", "theirs", "mine"]);
        fs::write(fixture.work.join("t"), "t").expect("write");
        fixture.git(&["add", "t"]);
        // As a commit that somebody else made and pushed.
        let mut command = std::process::Command::new("git");
        common::isolate(&mut command, fixture.dir.path());
        let committed = command
            .arg("-C")
            .arg(&fixture.work)
            .env("GIT_AUTHOR_EMAIL", "other@example.com")
            .env("GIT_COMMITTER_EMAIL", "other@example.com")
            .args(["commit", "-q", "-m", "theirs"])
            .status()
            .expect("git");
        assert!(committed.success());
        fixture.git(&["push", "-q", "-u", "origin", "theirs"]);
        fixture.git(&["switch", "-q", "mine"]);
        if amended {
            fixture.git(&["commit", "-q", "--amend", "-m", "mine, again"]);
        }
        fixture.git(&["switch", "-q", "main"]);
        main_moves(&fixture, "base", "b");
        let theirs = rev(&fixture, "theirs");

        let ran = run(
            &fixture,
            How {
                push: true,
                ..MERGE
            },
        );

        assert_eq!(ran.left("theirs"), Excluded::Others, "{amended}");
        assert_eq!(rev(&fixture, "theirs"), theirs);
        assert_eq!(on_remote(&fixture, "theirs"), theirs);
    }
}

#[test]
fn a_commit_of_others_that_the_user_cherry_picked_counts_as_work_of_the_user() {
    let fixture = fixture();
    on_branch(&fixture, "mine", "main", "m");
    fixture.git(&["switch", "-q", "-c", "picked", "main"]);
    fs::write(fixture.work.join("p"), "p").expect("write");
    fixture.git(&["add", "p"]);
    fixture.git(&[
        "commit",
        "-q",
        "--author",
        "Other <other@example.com>",
        "-m",
        "theirs",
    ]);
    fixture.git(&["switch", "-q", "-c", "fix", "mine"]);
    fixture.git(&["cherry-pick", "picked"]);
    fixture.git(&["switch", "-q", "main"]);
    main_moves(&fixture, "base", "b");

    let ran = run(&fixture, MERGE);

    ran.done("fix");
    assert_eq!(ran.left("picked"), Excluded::Others);
}
