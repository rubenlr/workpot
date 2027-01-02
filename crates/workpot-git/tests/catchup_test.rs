//! `catchup` of the current branch: what it plans, what it does, and what it leaves alone.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
use workpot_git::Error;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    Note, Outcome, Plan, Push, Pushed, Request, Restored, Runner, Session, Skip, Source, execute,
};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

/// How a test runs `catchup`.
#[derive(Clone, Copy, Default)]
struct How {
    push: bool,
    no_fetch: bool,
}

fn planned(fixture: &Fixture, how: How) -> (Repo, Plan) {
    let repo = Repo::discover(&fixture.work).expect("repo");
    let session = Session::start(&repo).expect("start");
    let unfetched = if how.no_fetch {
        Vec::new()
    } else {
        let patience = Patience {
            limit: Duration::from_secs(60),
            wanted: &|| true,
        };
        fetch_all(&repo, Asking::Nobody(patience)).expect("fetch")
    };
    let branches = Branches::read(&repo, &[]).expect("branches");
    let request = Request {
        push: how.push,
        fetched: !how.no_fetch,
        unfetched: &unfetched,
    };
    let plan = session.plan(&repo, &branches, &request).expect("plan");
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

fn run(repo: &Repo, plan: &Plan) -> Outcome {
    run_stopping(repo, plan, &|| false)
}

fn catchup(fixture: &Fixture, how: How) -> (Plan, Outcome) {
    let (repo, plan) = planned(fixture, how);
    let outcome = run(&repo, &plan);
    (plan, outcome)
}

fn head(fixture: &Fixture) -> String {
    fixture.git(&["rev-parse", "HEAD"])
}

fn rev(fixture: &Fixture, name: &str) -> String {
    fixture.git(&["rev-parse", name])
}

fn on_remote(fixture: &Fixture, name: &str) -> String {
    fixture.git_in(&fixture.remote, &["rev-parse", name])
}

fn status(fixture: &Fixture) -> String {
    fixture.git(&["status", "--porcelain"])
}

fn has(fixture: &Fixture, ancestor: &str) -> bool {
    fixture.git(&["rev-list", "HEAD"]).contains(ancestor)
}

fn write(fixture: &Fixture, file: &str, text: &str) {
    let path = fixture.work.join(file);
    fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    fs::write(path, text).expect("write");
}

fn read(fixture: &Fixture, file: &str) -> String {
    fs::read_to_string(fixture.work.join(file)).expect("read")
}

fn commit_text(fixture: &Fixture, file: &str, text: &str) {
    write(fixture, file, text);
    fixture.git(&["add", "-f", "--", file]);
    fixture.git(&["commit", "-q", "-m", file]);
}

/// Somebody else works on the branch `name` of the remote: `change` in a clone of their own.
fn elsewhere(fixture: &Fixture, name: &str, change: impl FnOnce(&dyn Fn(&[&str]) -> String)) {
    let root = fixture.dir.path();
    let other = root.join("other");
    if other.exists() {
        fs::remove_dir_all(&other).expect("remove");
    }
    fixture.git_in(root, &["clone", "-q", "remote.git", "other"]);
    fixture.git_in(&other, &["switch", "-q", name]);
    change(&|args| fixture.git_in(&other, args));
}

/// A commit on `main` of the remote, which the clone has not fetched.
fn main_moves(fixture: &Fixture, file: &str, text: &str) -> String {
    elsewhere(fixture, "main", |git| {
        let path = fixture.dir.path().join("other").join(file);
        fs::write(path, text).expect("write");
        git(&["add", "-f", "--", file]);
        git(&["commit", "-q", "-m", file]);
        git(&["push", "-q", "origin", "main"]);
    });
    on_remote(fixture, "main")
}

/// The current branch `feat`, created from `main`, with one commit, pushed.
fn feature() -> Fixture {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    fixture.commit("mine");
    fixture.git(&["push", "-q", "-u", "origin", "feat"]);
    fixture
}

fn hook(fixture: &Fixture, name: &str, body: &str) -> PathBuf {
    let path = fixture.work.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().expect("folder")).expect("hooks");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn done(outcome: &Outcome) -> &Pushed {
    match outcome {
        Outcome::Done { pushed, .. } => pushed,
        Outcome::Failed(failure) => panic!("{failure:?}"),
        Outcome::Stale(why) => panic!("{why}"),
    }
}

/// The branch is where it was, and nothing is left in the index, the work tree or `MERGE_HEAD`.
fn assert_untouched(fixture: &Fixture, start: &str) {
    assert_eq!(head(fixture), start);
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), "refs/heads/feat");
    assert_eq!(status(fixture), "");
    assert!(!fixture.work.join(".git/MERGE_HEAD").exists());
}

fn assert_failed_and_back(fixture: &Fixture, outcome: &Outcome, start: &str) {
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
    assert_untouched(fixture, start);
}

fn names(plan: &Plan) -> Vec<(Source, &str, bool)> {
    plan.steps
        .iter()
        .map(|step| (step.source, step.name.as_str(), step.fast_forward))
        .collect()
}

#[test]
fn a_branch_behind_its_base_gets_it_merged() {
    let fixture = feature();
    let main = main_moves(&fixture, "theirs", "x");
    let start = head(&fixture);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    assert_eq!(names(&plan), [(Source::Base, "origin/main", false)]);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(rev(&fixture, "HEAD^1"), start);
    assert_eq!(rev(&fixture, "HEAD^2"), main);
    assert_eq!(read(&fixture, "theirs"), "x");
    assert_eq!(status(&fixture), "");
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]),
        "Merge remote-tracking branch 'origin/main' into feat"
    );
    assert_eq!(on_remote(&fixture, "feat"), start, "not pushed");
}

#[test]
fn a_branch_behind_its_upstream_is_fast_forwarded() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(names(&plan), [(Source::Upstream, "origin/feat", true)]);
    done(&outcome);
    assert_eq!(head(&fixture), on_remote(&fixture, "feat"));
}

#[test]
fn a_branch_behind_both_is_updated_then_gets_the_base() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    fixture.commit("local");
    let main = main_moves(&fixture, "base", "b");
    let theirs = on_remote(&fixture, "feat");
    let start = head(&fixture);

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(
        names(&plan),
        [
            (Source::Upstream, "origin/feat", false),
            (Source::Base, "origin/main", false)
        ]
    );
    assert_eq!(*done(&outcome), Pushed::Done);
    assert!(has(&fixture, &theirs) && has(&fixture, &main) && has(&fixture, &start));
    assert_eq!(on_remote(&fixture, "feat"), head(&fixture));
}

#[test]
fn a_dry_run_changes_nothing_and_says_what_a_run_does() {
    let fixture = feature();
    fixture.commit("local");
    main_moves(&fixture, "base", "b");
    let start = head(&fixture);

    let (repo, plan) = planned(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_untouched(&fixture, &start);
    assert_eq!(
        plan.push,
        Push::To {
            remote: "origin".to_string()
        }
    );
    assert_eq!(names(&plan), [(Source::Base, "origin/main", false)]);
    // The simulated merges wrote no object into the repository.
    let loose = fixture.git(&["count-objects"]);
    let (_, again) = planned(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );
    assert_eq!(fixture.git(&["count-objects"]), loose);
    assert_eq!(names(&again), names(&plan));
    drop(repo);
}

#[test]
fn nothing_to_do_is_no_error() {
    let fixture = feature();

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.steps.len(), 0);
    assert_eq!(
        plan.push,
        Push::UpToDate {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(
        plan.notes,
        [Note::Contained {
            name: "origin/main".to_string()
        }]
    );
}

fn skipped(fixture: &Fixture) -> Skip {
    let start = head(fixture);
    let (plan, outcome) = catchup(
        fixture,
        How {
            push: true,
            ..How::default()
        },
    );
    assert_eq!(head(fixture), start, "{plan:?}", plan = plan.skip);
    assert_eq!(plan.steps.len(), 0);
    assert_eq!(*done(&outcome), Pushed::Not);
    plan.skip.expect("skipped")
}

#[test]
fn changed_and_staged_files_skip_the_branch() {
    for staged in [false, true] {
        let fixture = feature();
        main_moves(&fixture, "base", "b");
        write(&fixture, "mine", "changed");
        if staged {
            fixture.git(&["add", "mine"]);
        }

        assert_eq!(
            skipped(&fixture),
            Skip::Changed {
                paths: vec!["mine".into()],
                totals: None
            }
        );
        assert_eq!(read(&fixture, "mine"), "changed");
    }
}

#[test]
fn untracked_files_are_no_hindrance_until_one_is_in_the_way() {
    let fixture = feature();
    main_moves(&fixture, "base", "theirs");
    write(&fixture, "note", "n");

    let (plan, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    assert_eq!(plan.skip, None);
    assert_eq!(read(&fixture, "note"), "n");

    main_moves(&fixture, "other-file", "theirs");
    write(&fixture, "other-file", "mine");
    assert_eq!(skipped(&fixture), Skip::InTheWay(vec!["other-file".into()]));
    assert_eq!(read(&fixture, "other-file"), "mine");
}

#[test]
fn an_ignored_file_that_the_base_tracks_stays() {
    for upstream in [false, true] {
        let fixture = feature();
        write(&fixture, ".git/info/exclude", ".env\n");
        write(&fixture, ".env", "SECRET=mine");
        let name = if upstream { "feat" } else { "main" };
        elsewhere(&fixture, name, |git| {
            fs::write(fixture.dir.path().join("other/.env"), "theirs").expect("write");
            git(&["add", "-f", ".env"]);
            git(&["commit", "-q", "-m", "env"]);
            git(&["push", "-q", "origin", name]);
        });

        assert_eq!(skipped(&fixture), Skip::InTheWay(vec![".env".into()]));
        assert_eq!(read(&fixture, ".env"), "SECRET=mine");
    }
}

#[test]
fn a_file_where_a_folder_comes_and_a_folder_where_a_file_comes_stay() {
    let fixture = feature();
    write(&fixture, ".git/info/exclude", "dir\nfile\n");
    write(&fixture, "dir", "a file");
    elsewhere(&fixture, "main", |git| {
        let other = fixture.dir.path().join("other");
        fs::create_dir(other.join("dir")).expect("folder");
        fs::write(other.join("dir/in"), "x").expect("write");
        git(&["add", "-f", "dir/in"]);
        git(&["commit", "-q", "-m", "dir"]);
        git(&["push", "-q", "origin", "main"]);
    });
    assert_eq!(skipped(&fixture), Skip::InTheWay(vec!["dir".into()]));

    fs::remove_file(fixture.work.join("dir")).expect("remove");
    main_moves(&fixture, "file", "x");
    write(&fixture, "file/kept", "mine");
    assert_eq!(skipped(&fixture), Skip::InTheWay(vec!["file/kept".into()]));
    assert_eq!(read(&fixture, "file/kept"), "mine");
}

#[test]
fn a_name_that_differs_in_case_counts_where_the_file_system_ignores_it() {
    let fixture = feature();
    write(&fixture, ".git/info/exclude", "readme\n");
    write(&fixture, "readme", "mine");
    main_moves(&fixture, "README", "theirs");

    let (plan, _) = catchup(&fixture, How::default());

    assert_eq!(read(&fixture, "readme"), "mine");
    let ignores_case = fixture.git(&["config", "--default", "false", "core.ignorecase"]);
    assert_eq!(plan.skip.is_some(), ignores_case == "true");
}

#[test]
fn hidden_changes_skip_the_branch() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let fixture = feature();
        main_moves(&fixture, "base", "b");
        write(&fixture, "mine", "changed");
        fixture.git(&["update-index", flag, "mine"]);

        assert_eq!(
            skipped(&fixture),
            Skip::Hidden(vec!["mine".into()]),
            "{flag}"
        );
        assert_eq!(read(&fixture, "mine"), "changed");
    }
}

#[test]
fn a_sparse_checkout_is_caught_up() {
    let fixture = feature();
    commit_text(&fixture, "out/side", "o");
    fixture.git(&["push", "-q", "origin", "feat"]);
    fixture.git(&["sparse-checkout", "set", "--no-cone", "/*", "!/out/"]);
    assert!(!fixture.work.join("out/side").exists());
    main_moves(&fixture, "base", "b");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert!(!fixture.work.join("out/side").exists());
}

#[test]
fn an_operation_in_progress_skips_the_branch() {
    let fixture = feature();
    fixture.git(&["switch", "-q", "-c", "side", "main"]);
    commit_text(&fixture, "mine", "other");
    fixture.git(&["switch", "-q", "feat"]);
    let conflict = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        common::isolate(&mut command, fixture.dir.path());
        let output = command
            .arg("-C")
            .arg(&fixture.work)
            .args(args)
            .output()
            .expect("git");
        assert!(!output.status.success(), "{args:?}");
    };

    conflict(&["merge", "side"]);
    assert_eq!(
        planned(&fixture, How::default()).1.skip,
        Some(Skip::InProgress("merge"))
    );
    fixture.git(&["merge", "--abort"]);

    conflict(&["cherry-pick", "side"]);
    assert_eq!(
        planned(&fixture, How::default()).1.skip,
        Some(Skip::InProgress("cherry-pick"))
    );
    fixture.git(&["cherry-pick", "--abort"]);

    conflict(&["rebase", "side"]);
    let plan = planned(&fixture, How::default()).1;
    assert_eq!(plan.skip, Some(Skip::InProgress("rebase")));
    assert_eq!(plan.branch, None);
    fixture.git(&["rebase", "--abort"]);

    fixture.git(&["bisect", "start"]);
    assert_eq!(
        planned(&fixture, How::default()).1.skip,
        Some(Skip::InProgress("bisect"))
    );
}

fn refused(fixture: &Fixture) -> Error {
    let repo = Repo::discover(&fixture.work).expect("repo");
    Session::start(&repo).map(|_| ()).expect_err("an error")
}

#[test]
fn a_detached_head_and_a_branch_without_commits_stop() {
    let fixture = feature();
    fixture.git(&["switch", "-q", "--detach"]);
    assert!(matches!(refused(&fixture), Error::DetachedHead));

    fixture.git(&["switch", "-q", "--orphan", "empty"]);
    assert!(matches!(refused(&fixture), Error::Unborn));
}

#[test]
fn a_protected_branch_is_left_alone() {
    let fixture = feature();
    fixture.git(&["switch", "-q", "main"]);
    main_moves(&fixture, "base", "b");

    assert_eq!(skipped(&fixture), Skip::Protected);
}

#[test]
fn no_common_history_skips_the_branch() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "--orphan", "feat"]);
    fixture.commit("alone");

    assert_eq!(skipped(&fixture), Skip::NoBase);
}

#[test]
fn an_ambiguous_base_skips_the_branch() {
    let fixture = fixture();
    fixture.branch_with_commit("parent");
    fixture.git(&["switch", "-q", "-c", "feat", "parent"]);
    fixture.commit("mine");
    fixture.git(&["switch", "-q", "parent"]);
    fixture.commit("more");
    fixture.git(&["switch", "-q", "feat"]);
    fixture.git(&["reflog", "expire", "--expire=all", "--all"]);

    assert_eq!(skipped(&fixture), Skip::Ambiguous);
}

#[test]
fn somebody_forced_the_remote_back() {
    let fixture = feature();
    let dropped = head(&fixture);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    main_moves(&fixture, "base", "b");

    let skip = skipped(&fixture);

    assert_eq!(
        skip,
        Skip::Removed {
            upstream: "origin/feat".to_string(),
            reset: true
        }
    );
    assert!(
        skip.to_string().contains("git reset --hard 'origin/feat'"),
        "{skip}"
    );
    assert_eq!(head(&fixture), dropped, "local commits stay");
    assert_eq!(
        on_remote(&fixture, "feat"),
        rev(&fixture, "origin/feat"),
        "nothing pushed"
    );
    // Also in a later run, which fetches nothing new.
    assert!(matches!(skipped(&fixture), Skip::Removed { .. }));
}

#[test]
fn somebody_replaced_the_commits_of_the_remote() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--amend", "-m", "reworded"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    fixture.commit("unpushed");
    let replaced = on_remote(&fixture, "feat");

    let skip = skipped(&fixture);

    assert_eq!(
        skip,
        Skip::Removed {
            upstream: "origin/feat".to_string(),
            reset: false
        }
    );
    assert_eq!(on_remote(&fixture, "feat"), replaced);
}

#[test]
fn without_a_reflog_the_tip_before_the_fetch_still_counts() {
    let fixture = feature();
    fixture.git(&["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(fixture.work.join(".git/logs")).expect("logs");
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });

    assert!(matches!(skipped(&fixture), Skip::Removed { .. }));
}

#[test]
fn a_branch_rewritten_after_its_push_is_skipped_when_the_remote_moved_too() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });

    assert_eq!(
        skipped(&fixture),
        Skip::Rewritten {
            upstream: "origin/feat".to_string()
        }
    );
}

#[test]
fn a_rewritten_branch_is_not_pushed_and_not_merged_with_its_old_self() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    let start = head(&fixture);
    let pushed = on_remote(&fixture, "feat");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.skip, None);
    assert_eq!(
        plan.push,
        Push::Diverged {
            remote: "origin".to_string()
        }
    );
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(head(&fixture), start);
    assert_eq!(on_remote(&fixture, "feat"), pushed);
}

#[test]
fn a_remote_branch_with_main_merged_into_it_is_updated() {
    let fixture = feature();
    let main = main_moves(&fixture, "base", "b");
    elsewhere(&fixture, "feat", |git| {
        git(&["merge", "-q", "--no-edit", "origin/main"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    fixture.commit("local");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(names(&plan), [(Source::Upstream, "origin/feat", false)]);
    assert_eq!(*done(&outcome), Pushed::Done);
    assert!(has(&fixture, &main));
}

#[test]
fn settings_of_the_user_do_not_change_the_action() {
    let fixture = feature();
    for (key, value) in [
        ("branch.feat.mergeOptions", "--squash -s ours"),
        ("merge.ff", "only"),
        ("pull.twohead", "ours"),
        ("pull.rebase", "true"),
        ("push.followTags", "true"),
        ("push.default", "matching"),
        ("remote.pushDefault", "elsewhere"),
        ("branch.feat.pushRemote", "elsewhere"),
        ("remote.origin.push", "refs/heads/feat:refs/heads/other"),
        ("merge.conflictStyle", "diff3"),
    ] {
        fixture.git(&["config", key, value]);
    }
    fixture.git(&["switch", "-q", "main"]);
    fixture.git(&["switch", "-q", "feat"]);
    fixture.git(&["tag", "-a", "-m", "t", "mine-only"]);
    let main = main_moves(&fixture, "base", "b");

    let (_, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(rev(&fixture, "HEAD^2"), main);
    assert_eq!(read(&fixture, "base"), "b");
    assert_eq!(on_remote(&fixture, "feat"), head(&fixture));
    assert_eq!(fixture.git_in(&fixture.remote, &["tag"]), "");
    let branches = fixture.git_in(&fixture.remote, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches, "feat\nmain");
}

#[test]
fn an_upstream_of_main_is_no_place_to_push() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "origin/main"]);
    fixture.git(&["config", "push.default", "upstream"]);
    fixture.commit("mine");
    let main = on_remote(&fixture, "main");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.push, Push::NoUpstream);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "main"), main);
}

#[test]
fn a_deleted_upstream_is_not_created_again() {
    let fixture = feature();
    fixture.delete_on_remote("feat");

    let (plan, _) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.push, Push::UpstreamGone);
    assert_eq!(
        fixture.git_in(&fixture.remote, &["branch", "--list", "feat"]),
        ""
    );
}

#[test]
fn nothing_is_pushed_without_a_fetch() {
    let fixture = feature();
    fixture.commit("local");
    let pushed = on_remote(&fixture, "feat");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            no_fetch: true,
        },
    );

    assert_eq!(plan.push, Push::NotFetched);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), pushed);
}

#[test]
fn nothing_is_pushed_to_a_remote_that_could_not_be_fetched() {
    let fixture = feature();
    fixture.commit("local");
    let pushed = on_remote(&fixture, "feat");
    // It can be pushed to, and not be fetched from.
    fixture.git(&["config", "remote.origin.pushurl", "../remote.git"]);
    fixture.git(&["config", "remote.origin.url", "../nowhere.git"]);

    let (plan, _) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(
        plan.push,
        Push::FetchFailed {
            remote: "origin".to_string()
        }
    );
    assert_eq!(on_remote(&fixture, "feat"), pushed);
}

/// `feat` changes `mine`, and so does `main`.
fn conflicting() -> Fixture {
    let fixture = feature();
    main_moves(&fixture, "mine", "theirs");
    fixture
}

#[test]
fn a_predicted_conflict_leaves_the_branch_alone() {
    let fixture = conflicting();

    let skip = skipped(&fixture);

    assert!(
        matches!(&skip, Skip::Conflict { with, paths, finished } if with == "origin/main" && paths == &["mine"] && finished.is_empty()),
        "{skip:?}"
    );
}

#[test]
fn a_conflict_after_the_update_is_seen_before_anything_changes() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        fs::write(fixture.dir.path().join("other/shared"), "theirs").expect("write");
        git(&["add", "shared"]);
        git(&["commit", "-q", "-m", "shared"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    main_moves(&fixture, "shared", "base");

    assert!(matches!(skipped(&fixture), Skip::Conflict { .. }));
}

/// `feat` behind its upstream and behind `main`, with a change of `file` between the plan and the
/// run, so that the merge of the base fails after the update.
fn updated_then_failing() -> (Fixture, Repo, Plan, String) {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    main_moves(&fixture, "base", "b");
    let start = head(&fixture);
    let (repo, plan) = planned(&fixture, How::default());
    assert_eq!(plan.steps.len(), 2);
    (fixture, repo, plan, start)
}

#[test]
fn a_hook_that_fails_in_the_second_merge_takes_the_branch_back() {
    let (fixture, repo, plan, start) = updated_then_failing();
    hook(&fixture, "pre-merge-commit", "exit 1");

    let outcome = run(&repo, &plan);

    assert_failed_and_back(&fixture, &outcome, &start);
    assert!(!fixture.work.join("base").exists());
    // What was taken back does not count as what the branch had: the next run does it all.
    fs::remove_file(fixture.work.join(".git/hooks/pre-merge-commit")).expect("remove");
    let (plan, outcome) = catchup(&fixture, How::default());
    assert_eq!(plan.steps.len(), 2, "{:?}", plan.skip);
    done(&outcome);
}

#[test]
fn a_commit_message_hook_that_fails_is_undone() {
    let (fixture, repo, plan, start) = updated_then_failing();
    // The commit message hook runs once the merge is made: it fails the second one.
    hook(
        &fixture,
        "commit-msg",
        "grep -q origin/main \"$1\" && exit 1; exit 0",
    );

    let outcome = run(&repo, &plan);

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_conflict_that_was_not_predicted_is_undone() {
    let fixture = feature();
    commit_text(&fixture, ".gitattributes", "shared merge=flaky\n");
    commit_text(&fixture, "shared", "1\n");
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    commit_text(&fixture, "shared", "mine\n");
    elsewhere(&fixture, "main", |git| {
        fs::write(fixture.dir.path().join("other/shared"), "theirs\n").expect("write");
        git(&["commit", "-q", "-am", "theirs"]);
        git(&["push", "-q", "origin", "main"]);
    });
    let flag = fixture.dir.path().join("ran");
    let driver = format!("test ! -e {0} && : >{0}", flag.display());
    fixture.git(&["config", "merge.flaky.driver", &driver]);
    let start = head(&fixture);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None, "the driver settles the simulated merge");
    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_signature_that_fails_is_undone() {
    let (fixture, repo, plan, start) = updated_then_failing();
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.program", "false"]);

    let outcome = run(&repo, &plan);

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn a_wish_to_stop_takes_the_branch_back() {
    let (fixture, repo, plan, start) = updated_then_failing();
    let asked = Cell::new(0);

    let outcome = run_stopping(&repo, &plan, &|| {
        asked.set(asked.get() + 1);
        asked.get() > 1
    });

    assert_failed_and_back(&fixture, &outcome, &start);
}

#[test]
fn files_that_appear_while_it_runs_are_not_overwritten_on_the_way_back() {
    let fixture = feature();
    write(&fixture, ".git/info/exclude", "gone\n");
    commit_text(&fixture, "gone", "tracked");
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    elsewhere(&fixture, "main", |git| {
        git(&["rm", "-q", "gone"]);
        git(&["commit", "-q", "-m", "rm"]);
        git(&["push", "-q", "origin", "main"]);
    });
    fixture.commit("local");
    let (repo, plan) = planned(&fixture, How::default());
    // The hook makes an ignored file where the merge deleted one, then fails.
    hook(&fixture, "pre-merge-commit", "echo precious >gone; exit 1");

    let outcome = run(&repo, &plan);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(&failure.restored, Restored::Left { why } if why.contains("gone")),
        "{failure:?}"
    );
    assert_eq!(read(&fixture, "gone"), "precious\n");
}

#[test]
fn a_hook_that_commits_keeps_its_commit() {
    let fixture = feature();
    main_moves(&fixture, "base", "b");
    let (repo, plan) = planned(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );
    let pushed = on_remote(&fixture, "feat");
    hook(
        &fixture,
        "post-merge",
        "git commit -q --allow-empty -m bump",
    );

    let outcome = run(&repo, &plan);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(matches!(failure.restored, Restored::Left { .. }));
    assert_eq!(fixture.git(&["log", "-1", "--format=%s"]), "bump");
    assert_eq!(on_remote(&fixture, "feat"), pushed);
}

#[test]
fn a_push_that_a_hook_refuses_keeps_the_local_result() {
    let fixture = feature();
    main_moves(&fixture, "base", "b");
    let pushed = on_remote(&fixture, "feat");
    hook(&fixture, "pre-push", "echo missing dependencies; exit 1");
    let start = head(&fixture);

    let (_, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert!(matches!(done(&outcome), Pushed::Failed(_)));
    assert_ne!(head(&fixture), start);
    assert_eq!(on_remote(&fixture, "feat"), pushed);
}

/// `feat` from `main` with `release/2.0` and a feature merged in, and both have moved on.
fn three_bases() -> Fixture {
    let fixture = fixture();
    fixture.branch_with_commit("release/2.0");
    fixture.git(&["push", "-q", "-u", "origin", "release/2.0"]);
    fixture.branch_with_commit("topic");
    fixture.git(&["push", "-q", "-u", "origin", "topic"]);
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    fixture.commit("mine");
    for name in ["release/2.0", "topic"] {
        fixture.git(&["merge", "-q", "--no-edit", name]);
    }
    for name in ["release/2.0", "topic"] {
        fixture.git(&["switch", "-q", name]);
        fixture.commit(&format!("more-{}", name.replace('/', "-")));
        fixture.git(&["push", "-q", "origin", name]);
    }
    fixture.git(&["switch", "-q", "feat"]);
    fixture
}

#[test]
fn several_top_bases_are_merged_in_their_order() {
    let fixture = three_bases();
    let release = rev(&fixture, "release/2.0");
    let topic = rev(&fixture, "topic");
    main_moves(&fixture, "base", "b");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(
        names(&plan),
        [
            (Source::Base, "origin/release/2.0", false),
            (Source::Base, "topic", false)
        ]
    );
    done(&outcome);
    assert!(has(&fixture, &release) && has(&fixture, &topic));
    // `release/2.0` is behind `main`, which is not merged directly.
    assert!(!fixture.work.join("base").exists());
    assert!(
        plan.notes.contains(&Note::Behind {
            name: "origin/release/2.0".to_string(),
            lower: "origin/main".to_string(),
            commits: 1
        }),
        "{:?}",
        plan.notes
    );
}

#[test]
fn a_base_that_a_later_one_contains_is_not_merged_on_its_own() {
    let fixture = three_bases();
    fixture.git(&["switch", "-q", "topic"]);
    fixture.git(&["merge", "-q", "--no-edit", "release/2.0"]);
    fixture.git(&["switch", "-q", "feat"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    assert_eq!(plan.steps.len(), 1, "{:?} {:?}", plan.skip, plan.notes);
}

#[test]
fn a_parent_that_the_fetch_prunes_is_still_a_base() {
    let fixture = fixture();
    fixture.branch_with_commit("parent");
    fixture.git(&["push", "-q", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "feat", "origin/parent", "--no-track"]);
    fixture.git(&["branch", "-q", "-D", "parent"]);
    fixture.commit("mine");
    // Landed by a merge, and deleted, by somebody else.
    elsewhere(&fixture, "main", |git| {
        git(&["merge", "-q", "--no-ff", "-m", "land", "origin/parent"]);
        git(&["push", "-q", "origin", "main", ":parent"]);
    });

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(
        names(&plan),
        [(Source::Base, "origin/main", false)],
        "{:?}",
        plan.skip
    );
    done(&outcome);
}

#[test]
fn the_bases_of_a_parent_that_squashed_and_conflicts_are_merged_by_hand() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "parent", "main"]);
    commit_text(&fixture, "shared", "one\n");
    fixture.git(&["switch", "-q", "-c", "feat", "parent"]);
    commit_text(&fixture, "shared", "one\ntwo\n");
    fixture.git(&["switch", "-q", "feat"]);
    elsewhere(&fixture, "main", |git| {
        fs::write(fixture.dir.path().join("other/shared"), "one\n").expect("write");
        git(&["add", "shared"]);
        git(&["commit", "-q", "-m", "squash"]);
        git(&["push", "-q", "origin", "main"]);
    });

    let skip = skipped(&fixture);

    assert!(
        skip.to_string()
            .contains("parent has landed, so merge origin/main by hand"),
        "{skip}"
    );
}

#[test]
fn a_push_of_ones_own_that_replaced_commits_is_no_removal() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    fixture.git(&["push", "-q", "--force", "origin", "feat"]);
    main_moves(&fixture, "base", "b");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.skip, None);
    assert_eq!(*done(&outcome), Pushed::Done);
}

#[test]
fn a_parent_that_was_deleted_before_it_landed_is_merged_by_its_commit() {
    let fixture = fixture();
    fixture.branch_with_commit("parent");
    fixture.git(&["push", "-q", "origin", "parent"]);
    fixture.git(&["switch", "-q", "-c", "feat", "parent"]);
    fixture.git(&["branch", "-q", "-D", "parent"]);
    fixture.commit("mine");
    elsewhere(&fixture, "parent", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "last"]);
        git(&["push", "-q", "origin", "parent"]);
    });
    fixture.git(&["fetch", "-q", "origin"]);
    let last = rev(&fixture, "origin/parent");
    fixture.delete_on_remote("parent");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(
        names(&plan),
        [(Source::Base, "origin/parent", false)],
        "{:?}",
        plan.skip
    );
    done(&outcome);
    assert_eq!(rev(&fixture, "HEAD^2"), last);
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]),
        "Merge branch 'origin/parent' into feat"
    );
}

/// A tag of the name of the base must not be merged instead of it.
#[test]
fn a_tag_that_shadows_the_base_is_not_merged() {
    let fixture = feature();
    fixture.git(&["tag", "origin/main", "HEAD"]);
    let main = main_moves(&fixture, "base", "b");

    let (_, outcome) = catchup(&fixture, How::default());

    done(&outcome);
    assert_eq!(rev(&fixture, "HEAD^2"), main);
}

#[test]
fn a_linked_worktree_and_its_own_hooks_folder_work_the_same() {
    let fixture = feature();
    fixture.git(&["switch", "-q", "main"]);
    let linked = fixture.dir.path().join("linked");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        linked.to_str().expect("path"),
        "feat",
    ]);
    let hooks = fixture.dir.path().join("hooks");
    fs::create_dir(&hooks).expect("folder");
    let veto = hooks.join("pre-merge-commit");
    fs::write(&veto, "#!/bin/sh\nexit 1\n").expect("write");
    fs::set_permissions(&veto, fs::Permissions::from_mode(0o755)).expect("chmod");
    fixture.git(&["config", "core.hooksPath", hooks.to_str().expect("path")]);
    main_moves(&fixture, "base", "b");
    let start = fixture.git_in(&linked, &["rev-parse", "HEAD"]);
    let linked = Fixture {
        work: linked,
        remote: fixture.remote,
        dir: fixture.dir,
    };

    let (_, outcome) = catchup(&linked, How::default());

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        failure.restored,
        Restored::AtStart {
            changed: Vec::new()
        }
    );
    assert_eq!(head(&linked), start);
    assert_eq!(status(&linked), "");

    fs::remove_file(veto).expect("remove");
    let (_, outcome) = catchup(&linked, How::default());
    done(&outcome);
    assert_eq!(read(&linked, "base"), "b");
}

#[test]
fn a_branch_without_commits_of_its_own_is_fast_forwarded_to_its_base() {
    let fixture = fixture();
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    let main = main_moves(&fixture, "base", "b");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(names(&plan), [(Source::Base, "origin/main", true)]);
    done(&outcome);
    assert_eq!(head(&fixture), main);
}

#[test]
fn the_merge_drivers_of_the_user_settle_the_simulated_and_the_real_merge() {
    let fixture = conflicting();
    write(&fixture, ".git/info/attributes", "mine merge=keep\n");
    fixture.git(&["config", "merge.keep.driver", "true"]);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(read(&fixture, "mine"), "mine");
}

#[test]
fn the_rename_settings_of_the_user_count_for_the_simulated_merge() {
    for renames in ["true", "false"] {
        let fixture = feature();
        commit_text(&fixture, "long", "1\n2\n3\n4\n5\n");
        fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
        commit_text(&fixture, "long", "1\n2\n3\n4\nfive\n");
        elsewhere(&fixture, "main", |git| {
            git(&["mv", "long", "moved"]);
            git(&["commit", "-q", "-m", "moved"]);
            git(&["push", "-q", "origin", "main"]);
        });
        fixture.git(&["config", "merge.renames", renames]);

        let (plan, outcome) = catchup(&fixture, How::default());

        done(&outcome);
        assert_eq!(plan.skip.is_none(), renames == "true", "{:?}", plan.skip);
        assert_eq!(status(&fixture), "");
    }
}

/// An earlier fetch can have taken commits off the upstream, and nothing says so.
#[test]
fn nothing_is_pushed_when_git_keeps_no_reflog() {
    let fixture = feature();
    fixture.git(&["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(fixture.work.join(".git/logs")).expect("logs");
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    fixture.git(&["fetch", "-q", "origin"]);
    let removed_from = on_remote(&fixture, "feat");

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.push, Push::NoReflog);
    assert_eq!(*done(&outcome), Pushed::Not);
    assert_eq!(on_remote(&fixture, "feat"), removed_from);
}

/// Git runs `post-merge` when `HEAD` is at the result already, so an end of git there leaves it.
#[test]
fn git_killed_after_the_merge_is_made_takes_the_branch_back() {
    // A merge commit, a fast-forward, and a second step after one that was done.
    for (theirs, mine, kill_at) in [(false, true, 1), (true, false, 1), (true, true, 2)] {
        let fixture = feature();
        if theirs {
            theirs_moves(&fixture);
        }
        if mine {
            fixture.commit("local");
        }
        if !theirs || kill_at == 2 {
            main_moves(&fixture, "base", "b");
        }
        let start = head(&fixture);
        let (repo, plan) = planned(&fixture, How::default());
        assert_eq!(plan.skip, None);
        hook(
            &fixture,
            "post-merge",
            &format!("echo . >>.git/ran; [ $(wc -l <.git/ran) -lt {kill_at} ] || kill -KILL $PPID"),
        );

        let outcome = run(&repo, &plan);

        assert_failed_and_back(&fixture, &outcome, &start);
    }
}

/// Somebody else adds an empty commit to `feat` on the remote.
fn theirs_moves(fixture: &Fixture) {
    elsewhere(fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
}

#[test]
fn a_removal_is_seen_when_what_it_led_to_is_pruned() {
    let fixture = feature();
    for message in ["first", "second"] {
        elsewhere(&fixture, "feat", |git| {
            git(&["commit", "-q", "--amend", "-m", message]);
            git(&["push", "-q", "--force", "origin", "feat"]);
        });
        fixture.git(&["fetch", "-q"]);
    }
    let replaced = on_remote(&fixture, "feat");
    // The tip that the first removal led to is gone, as `gc` prunes it.
    let gone = rev(&fixture, "origin/feat@{1}");
    let (folder, file) = gone.split_at(2);
    fs::remove_file(fixture.work.join(".git/objects").join(folder).join(file)).expect("prune");

    let skip = skipped(&fixture);

    assert!(matches!(skip, Skip::Removed { .. }), "{skip:?}");
    assert_eq!(on_remote(&fixture, "feat"), replaced);
}

#[test]
fn a_run_of_an_outdated_plan_does_nothing_and_says_so() {
    let fixture = feature();
    main_moves(&fixture, "base", "b");
    let (repo, plan) = planned(&fixture, How::default());
    fixture.commit("since");
    let now = head(&fixture);

    let outcome = run(&repo, &plan);

    assert!(matches!(outcome, Outcome::Stale(_)), "{outcome:?}");
    assert_untouched(&fixture, &now);
}

/// What git itself writes down is what decides whether a push can be judged. A key without `=`
/// is not among them: git 2.54 stops with "missing value" on it.
#[test]
fn the_reflog_setting_is_read_as_git_reads_it() {
    for setting in [
        "logAllRefUpdates =",
        "logAllRefUpdates = always",
        "logAllRefUpdates = 0",
        "logAllRefUpdates = Off",
        "logAllRefUpdates = 1",
    ] {
        let fixture = feature();
        fixture.commit("local");
        let config = fixture.work.join(".git/config");
        let mut text = read(&fixture, ".git/config");
        text.push_str(&format!("[core]\n\t{setting}\n"));
        fs::write(config, text).expect("config");
        // A ref that has no reflog yet gets one only if git keeps them.
        fixture.git(&["update-ref", "refs/remotes/origin/probe", "HEAD"]);
        let kept = fixture
            .work
            .join(".git/logs/refs/remotes/origin/probe")
            .exists();

        let (_, plan) = planned(
            &fixture,
            How {
                push: true,
                ..How::default()
            },
        );

        assert_eq!(
            plan.push == Push::NoReflog,
            !kept,
            "{setting}: {:?}",
            plan.push
        );
    }
}

#[test]
fn a_revert_and_git_am_in_progress_skip_the_branch() {
    let fixture = feature();
    commit_text(&fixture, "shared", "one\n");
    commit_text(&fixture, "shared", "two\n");
    let skip = || planned(&fixture, How::default()).1.skip;

    refuses(&fixture, &["revert", "--no-edit", "HEAD~1"]);
    assert_eq!(skip(), Some(Skip::InProgress("revert")));
    fixture.git(&["revert", "--abort"]);

    let patch = fixture.git(&["format-patch", "-1", "HEAD"]);
    refuses(&fixture, &["am", &patch]);
    assert_eq!(skip(), Some(Skip::InProgress("rebase or `git am`")));
}

/// Git that has to stop, as on a conflict.
fn refuses(fixture: &Fixture, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    common::isolate(&mut command, fixture.dir.path());
    let output = command
        .arg("-C")
        .arg(&fixture.work)
        .args(args)
        .output()
        .expect("git");
    assert!(!output.status.success(), "{args:?}");
}

/// `feat` with `release/2.0` and `topic` as top bases, which both change `shared` since.
fn two_bases_that_change_a_file(driver: Option<&str>) -> Fixture {
    let fixture = fixture();
    commit_text(&fixture, ".gitattributes", "shared merge=flaky\n");
    commit_text(&fixture, "shared", "0\n");
    fixture.git(&["push", "-q", "origin", "main"]);
    for name in ["release/2.0", "topic"] {
        fixture.git(&["switch", "-q", "-c", name, "main"]);
        fixture.commit(&name.replace('/', "-"));
        fixture.git(&["push", "-q", "-u", "origin", name]);
    }
    fixture.git(&["switch", "-q", "-c", "feat", "main"]);
    fixture.commit("mine");
    for name in ["release/2.0", "topic"] {
        fixture.git(&["merge", "-q", "--no-edit", name]);
    }
    for name in ["release/2.0", "topic"] {
        fixture.git(&["switch", "-q", name]);
        commit_text(&fixture, "shared", &format!("{name}\n"));
        fixture.git(&["push", "-q", "origin", name]);
    }
    fixture.git(&["switch", "-q", "feat"]);
    if let Some(driver) = driver {
        fixture.git(&["config", "merge.flaky.driver", driver]);
    }
    fixture
}

#[test]
fn a_conflict_in_the_second_of_two_merges_is_predicted() {
    let fixture = two_bases_that_change_a_file(None);

    let skip = skipped(&fixture);

    assert!(
        matches!(&skip, Skip::Conflict { with, .. } if with == "topic"),
        "{skip:?}"
    );
}

/// Also: `rerere` records nothing of it.
#[test]
fn a_conflict_in_the_second_of_two_merges_that_was_not_predicted_is_undone() {
    let flag = "\"$(git rev-parse --git-common-dir)/ran\"";
    // Settles the simulated merge, and leaves a conflict in the real one.
    let driver = format!(
        "test ! -e {flag} && : >{flag} || \
         {{ printf '<<<<<<< a\\nx\\n=======\\ny\\n>>>>>>> b\\n' >%A; false; }}"
    );
    let fixture = two_bases_that_change_a_file(Some(&driver));
    fixture.git(&["config", "rerere.enabled", "true"]);
    let start = head(&fixture);

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.steps.len(), 2, "{:?}", plan.skip);
    assert_failed_and_back(&fixture, &outcome, &start);
    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(failure.with.as_deref(), Some("topic"));
    let recorded =
        fs::read_dir(fixture.work.join(".git/rr-cache")).map_or(0, std::iter::Iterator::count);
    assert_eq!(recorded, 0);
}

#[test]
fn a_branch_name_with_an_equals_sign_is_caught_up_unless_it_has_merge_options() {
    let fixture = feature();
    fixture.git(&["branch", "-q", "-m", "a=b"]);
    main_moves(&fixture, "base", "b");
    let start = head(&fixture);
    fixture.git(&["config", "branch.a=b.mergeoptions", "-s ours"]);

    let (_, outcome) = catchup(&fixture, How::default());

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        failure.why.contains("remove branch.a=b.mergeoptions"),
        "{}",
        failure.why
    );
    assert_eq!(head(&fixture), start);

    fixture.git(&["config", "--unset", "branch.a=b.mergeoptions"]);
    let (_, outcome) = catchup(&fixture, How::default());
    done(&outcome);
    assert_eq!(read(&fixture, "base"), "b");
}

#[test]
fn a_submodule_is_left_as_it_is() {
    let fixture = feature();
    let root = fixture.dir.path().to_path_buf();
    fixture.git_in(&root, &["init", "-q", "-b", "main", "lib"]);
    let lib = root.join("lib");
    fixture.git_in(&lib, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    fixture.git(&[&add[..], &["../lib", "lib"]].concat());
    fixture.git(&["commit", "-q", "-m", "lib"]);
    let checked_out = fixture.git_in(&fixture.work.join("lib"), &["rev-parse", "HEAD"]);
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    fixture.git_in(&lib, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let two = fixture.git_in(&lib, &["rev-parse", "HEAD"]);
    elsewhere(&fixture, "main", |git| {
        git(&["update-index", "--cacheinfo", &format!("160000,{two},lib")]);
        git(&["commit", "-q", "-m", "bump"]);
        git(&["push", "-q", "origin", "main"]);
    });
    fixture.git(&["config", "submodule.recurse", "true"]);
    // A change inside it is no reason to skip.
    write(&fixture, "lib/scratch", "s");

    let (plan, outcome) = catchup(&fixture, How::default());

    assert_eq!(plan.skip, None);
    done(&outcome);
    assert_eq!(
        fixture.git_in(&fixture.work.join("lib"), &["rev-parse", "HEAD"]),
        checked_out
    );
    assert_eq!(read(&fixture, "lib/scratch"), "s");
}

/// Git refuses the change of the ref, as when it has moved since it was looked at.
#[test]
fn a_way_back_that_cannot_move_the_branch_leaves_it_and_its_files() {
    let (fixture, repo, plan, start) = updated_then_failing();
    hook(&fixture, "pre-merge-commit", "exit 1");
    hook(
        &fixture,
        "reference-transaction",
        &format!("[ \"$1\" != prepared ] || ! grep -q ' {start} refs/heads/feat$'"),
    );

    let outcome = run(&repo, &plan);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(failure.restored, Restored::Left { .. }),
        "{failure:?}"
    );
    assert_eq!(
        head(&fixture),
        on_remote(&fixture, "feat"),
        "after the update"
    );
    assert_eq!(status(&fixture), "");
}

#[test]
fn what_is_staged_from_elsewhere_during_a_merge_is_not_thrown_away() {
    for body in [
        "echo x >extra; git add extra; exit 1",
        "echo x >mine; git add mine; exit 1",
    ] {
        let fixture = feature();
        main_moves(&fixture, "base", "b");
        let (repo, plan) = planned(&fixture, How::default());
        hook(&fixture, "pre-merge-commit", body);

        let outcome = run(&repo, &plan);

        let Outcome::Failed(failure) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(
            matches!(failure.restored, Restored::Left { .. }),
            "{body}: {failure:?}"
        );
        let staged = fixture.git(&["diff", "--cached", "--name-only"]);
        assert!(
            staged.contains("extra") || staged.contains("mine"),
            "{staged}"
        );
    }
}

#[test]
fn what_is_staged_between_two_steps_stops_the_way_back() {
    let (fixture, repo, plan, _) = updated_then_failing();
    let asked = Cell::new(0);

    let outcome = run_stopping(&repo, &plan, &|| {
        asked.set(asked.get() + 1);
        if asked.get() < 2 {
            return false;
        }
        write(&fixture, "extra", "x");
        fixture.git(&["add", "extra"]);
        true
    });

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        failure.restored,
        Restored::Left {
            why: "the index holds changes of something else".to_string()
        }
    );
    assert_eq!(read(&fixture, "extra"), "x");
}

/// `parent` and `x`, both merged into `feat`, of which only the reflogs say which is below.
#[test]
fn bases_without_an_order_skip_the_branch() {
    let fixture = fixture();
    let create = |name: &str, from: &str| {
        fixture.git(&["switch", "-q", "--no-track", "-c", name, from]);
    };
    create("parent", "main");
    fixture.commit("p1");
    create("x", "parent");
    fixture.commit("x1");
    fixture.git(&["switch", "-q", "parent"]);
    fixture.commit("p2");
    create("feat", "main");
    fixture.commit("own1");
    for name in ["parent", "x"] {
        fixture.git(&["merge", "-q", "--no-edit", name]);
    }
    fixture.git(&["reflog", "expire", "--expire=all", "--all"]);

    assert_eq!(skipped(&fixture), Skip::Ambiguous);
    let found = planned(&fixture, How::default())
        .1
        .found
        .expect("looked for");
    let workpot_git::base::Answer::Bases(graph) = &found.answer else {
        panic!("{:?}", found.answer);
    };
    let order =
        |a: &workpot_git::base::Ambiguity| matches!(a.doubt, workpot_git::base::Doubt::Order(_));
    assert!(graph.ambiguous.iter().any(order), "{graph:#?}");
}

#[test]
fn a_commit_made_during_the_way_back_stays() {
    let (fixture, repo, plan, _) = updated_then_failing();
    hook(&fixture, "pre-merge-commit", ": >.git/failed; exit 1");
    // Runs when git writes the index: once the failed merge is left, another program commits.
    hook(
        &fixture,
        "post-index-change",
        "[ -e .git/failed ] && [ ! -e .git/MERGE_HEAD ] && [ ! -e .git/moved ] || exit 0\n\
         : >.git/moved\n\
         git update-ref refs/heads/feat $(git commit-tree -p HEAD -m meanwhile 'HEAD^{tree}')",
    );

    let outcome = run(&repo, &plan);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(failure.restored, Restored::Left { .. }),
        "{failure:?}"
    );
    assert_eq!(fixture.git(&["log", "-1", "--format=%s"]), "meanwhile");
}

/// The push is plain: what arrives after the fetch is not replaced.
#[test]
fn a_commit_that_reaches_the_remote_after_the_fetch_stays() {
    let fixture = feature();
    fixture.commit("local");
    let (repo, plan) = planned(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );
    theirs_moves(&fixture);
    let theirs = on_remote(&fixture, "feat");

    let outcome = run(&repo, &plan);

    assert!(matches!(done(&outcome), Pushed::Failed(_)));
    assert_eq!(on_remote(&fixture, "feat"), theirs);
}

/// `submodule.recurse` would make the way back refuse a submodule with changes.
#[test]
fn a_changed_submodule_is_no_hindrance_on_the_way_back() {
    let fixture = feature();
    let root = fixture.dir.path().to_path_buf();
    fixture.git_in(&root, &["init", "-q", "-b", "main", "lib"]);
    let lib = root.join("lib");
    let lib_commit = |text: &str| {
        fs::write(lib.join("code"), text).expect("write");
        fixture.git_in(&lib, &["add", "code"]);
        fixture.git_in(&lib, &["commit", "-q", "-m", text]);
        fixture.git_in(&lib, &["rev-parse", "HEAD"])
    };
    lib_commit("one");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    fixture.git(&[&add[..], &["../lib", "lib"]].concat());
    fixture.git(&["commit", "-q", "-m", "lib"]);
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    let two = lib_commit("two");
    fixture.git_in(&fixture.work.join("lib"), &["fetch", "-q", "origin"]);
    // The update brings the new commit of the submodule, then the merge of the base fails.
    elsewhere(&fixture, "feat", |git| {
        git(&["update-index", "--cacheinfo", &format!("160000,{two},lib")]);
        git(&["commit", "-q", "-m", "bump"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    main_moves(&fixture, "base", "b");
    fixture.git(&["config", "submodule.recurse", "true"]);
    write(&fixture, "lib/code", "in work");
    let start = head(&fixture);
    let (repo, plan) = planned(&fixture, How::default());
    assert_eq!(plan.steps.len(), 2, "{:?}", plan.skip);
    hook(&fixture, "pre-merge-commit", "exit 1");

    let outcome = run(&repo, &plan);

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        failure.restored,
        Restored::AtStart {
            changed: Vec::new()
        }
    );
    assert_eq!(head(&fixture), start);
    assert_eq!(read(&fixture, "lib/code"), "in work");
}

/// Git removes the folder of a submodule that a file replaces, with all that is not committed.
#[test]
fn a_file_that_replaces_a_submodule_does_not_remove_its_folder() {
    let fixture = feature();
    let root = fixture.dir.path().to_path_buf();
    fixture.git_in(&root, &["init", "-q", "-b", "main", "lib"]);
    let lib = root.join("lib");
    fs::write(lib.join("code"), "one").expect("write");
    fixture.git_in(&lib, &["add", "code"]);
    fixture.git_in(&lib, &["commit", "-q", "-m", "one"]);
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    fixture.git(&[&add[..], &["../lib", "lib"]].concat());
    fixture.git(&["commit", "-q", "-m", "lib"]);
    fixture.git(&["push", "-q", "origin", "HEAD:main", "feat"]);
    elsewhere(&fixture, "main", |git| {
        git(&["rm", "-q", "--cached", "lib"]);
        let file = fixture.dir.path().join("other/lib");
        fs::remove_dir(&file).expect("the empty folder of the submodule");
        fs::write(file, "a file").expect("write");
        git(&["add", "lib"]);
        git(&["commit", "-q", "-m", "lib is a file"]);
        git(&["push", "-q", "origin", "main"]);
    });
    write(&fixture, "lib/code", "in work");
    let start = head(&fixture);

    let skip = skipped(&fixture);

    assert!(matches!(skip, Skip::InTheWay(_)), "{skip:?}");
    assert_eq!(head(&fixture), start);
    assert_eq!(read(&fixture, "lib/code"), "in work");
}

/// A hook that changes `feat` on the remote while the run merges, after the fetch.
fn remote_changes_during_the_run(fixture: &Fixture, args: &str) {
    let remote = fixture.remote.display();
    hook(
        fixture,
        "pre-merge-commit",
        &format!("unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE\ngit -C '{remote}' {args}"),
    );
}

fn push_after_the_remote_changed(args: impl FnOnce(&str) -> String) -> (Fixture, Pushed) {
    let fixture = feature();
    let first = head(&fixture);
    fixture.commit("second");
    fixture.git(&["push", "-q", "origin", "feat"]);
    main_moves(&fixture, "base", "b");
    remote_changes_during_the_run(&fixture, &args(&first));

    let (plan, outcome) = catchup(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(
        plan.push,
        Push::To {
            remote: "origin".to_string()
        }
    );
    let pushed = done(&outcome).clone();
    (fixture, pushed)
}

/// A plain push would bring the commit back: it is ahead of what is left there.
#[test]
fn a_commit_that_is_removed_from_the_remote_during_the_run_stays_removed() {
    let mut first = String::new();

    let (fixture, pushed) = push_after_the_remote_changed(|commit| {
        first = commit.to_string();
        format!("update-ref refs/heads/feat {commit}")
    });

    assert!(matches!(pushed, Pushed::Failed(_)), "{pushed:?}");
    assert_eq!(on_remote(&fixture, "feat"), first);
}

#[test]
fn an_upstream_that_is_deleted_during_the_run_is_not_created_again() {
    let (fixture, pushed) =
        push_after_the_remote_changed(|_| "update-ref -d refs/heads/feat".to_string());

    assert!(matches!(pushed, Pushed::Failed(_)), "{pushed:?}");
    assert_eq!(
        fixture.git_in(&fixture.remote, &["for-each-ref", "refs/heads/feat"]),
        ""
    );
}

#[test]
fn files_that_git_leaves_when_it_fails_in_a_checkout_are_named() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        let other = fixture.dir.path().join("other");
        fs::write(other.join(".gitattributes"), "*.bin filter=fails\n").expect("write");
        fs::write(other.join("added"), "a").expect("write");
        fs::write(other.join("z.bin"), "data").expect("write");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "filtered"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    fixture.git(&["config", "filter.fails.smudge", "false"]);
    fixture.git(&["config", "filter.fails.required", "true"]);
    let start = head(&fixture);

    let (_, outcome) = catchup(&fixture, How::default());

    let Outcome::Failed(failure) = outcome else {
        panic!("{outcome:?}");
    };
    let Restored::AtStart { changed } = failure.restored else {
        panic!("{:?}", failure.restored);
    };
    assert_eq!(head(&fixture), start);
    for left in [".gitattributes", "added"] {
        assert!(fixture.work.join(left).exists(), "{left}");
        assert!(changed.contains(&PathBuf::from(left)), "{changed:?}");
    }
}

#[test]
fn a_push_that_was_asked_for_is_not_lost_when_the_branch_is_skipped() {
    let fixture = feature();
    write(&fixture, "mine", "changed");

    let (_, plan) = planned(
        &fixture,
        How {
            push: true,
            ..How::default()
        },
    );

    assert_eq!(plan.push, Push::Skipped);
}

/// A commit that is dated after what is in the reflogs, without waiting for the clock.
fn commit_later(fixture: &Fixture, message: &str) {
    let mut command = std::process::Command::new("git");
    common::isolate(&mut command, fixture.dir.path());
    let later = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        + 1000;
    let status = command
        .env("GIT_COMMITTER_DATE", format!("@{later} +0000"))
        .arg("-C")
        .arg(&fixture.work)
        .args(["commit", "-q", "--allow-empty", "-m", message])
        .status()
        .expect("git");
    assert!(status.success());
}

const PUSH: How = How {
    push: true,
    no_fetch: false,
};

/// Somebody deletes `feat` and pushes it again without its last commit, and other fetches than
/// that of `catchup` see both: git drops the reflog of the remote-tracking branch with the branch.
#[test]
fn what_was_removed_with_a_branch_that_came_back_is_not_pushed() {
    for local_reflog in [true, false] {
        let fixture = feature();
        fixture.delete_on_remote("feat");
        fixture.git(&["fetch", "-q", "--prune"]);
        fixture.git_in(&fixture.remote, &["branch", "-q", "feat", "main"]);
        fixture.git(&["fetch", "-q"]);
        main_moves(&fixture, "base", "b");
        if !local_reflog {
            fixture.git(&["reflog", "expire", "--expire=all", "refs/heads/feat"]);
        }
        let theirs = on_remote(&fixture, "feat");

        let (plan, outcome) = catchup(&fixture, PUSH);

        assert_eq!(
            plan.push,
            Push::Unknowable {
                remote: "origin".to_string(),
                branch: "feat".to_string()
            },
            "local reflog: {local_reflog}"
        );
        assert!(
            plan.push.to_string().contains("`git push 'origin' 'feat'`"),
            "{}",
            plan.push
        );
        assert_eq!(*done(&outcome), Pushed::Not);
        assert_eq!(on_remote(&fixture, "feat"), theirs);
        assert_eq!(read(&fixture, "base"), "b", "the local steps are done");
    }
}

/// A clone in which `feat`, made by somebody else, is checked out.
fn colleagues_branch() -> Fixture {
    let fixture = fixture();
    fixture.git_in(&fixture.remote, &["branch", "-q", "feat", "main"]);
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    fixture
}

#[test]
fn a_branch_that_somebody_else_made_is_pushed() {
    // Fetched into a clone that is there, or cloned with it, and with the local reflog or not.
    for (fresh, local_reflog) in [(false, true), (false, false), (true, true), (true, false)] {
        let fixture = colleagues_branch();
        if fresh {
            fs::remove_dir_all(&fixture.work).expect("remove");
            fixture.git_in(fixture.dir.path(), &["clone", "-q", "remote.git", "work"]);
        } else {
            fixture.git(&["fetch", "-q"]);
        }
        fixture.git(&["switch", "-q", "feat"]);
        commit_later(&fixture, "mine");
        if !local_reflog {
            fixture.git(&["reflog", "expire", "--expire=all", "refs/heads/feat"]);
        }

        let (plan, outcome) = catchup(&fixture, PUSH);

        assert_eq!(
            *done(&outcome),
            Pushed::Done,
            "{fresh} {local_reflog}: {:?}",
            plan.push
        );
        assert_eq!(on_remote(&fixture, "feat"), head(&fixture));
    }
}

#[test]
fn a_branch_that_was_first_pushed_from_here_is_pushed() {
    let fixture = feature();
    elsewhere(&fixture, "feat", |git| {
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "origin", "feat"]);
    });
    fixture.commit("local");

    let (plan, outcome) = catchup(&fixture, PUSH);

    assert_eq!(*done(&outcome), Pushed::Done, "{:?}", plan.push);
}

/// `feat` with a second commit, `secret`, pushed. `replace` then changes it here without a push,
/// and somebody else takes it off the remote branch.
fn replaced_here_and_removed_there(replace: impl FnOnce(&Fixture)) -> (Fixture, String) {
    let fixture = feature();
    commit_text(&fixture, "secret", "secret");
    fixture.git(&["push", "-q", "origin", "feat"]);
    replace(&fixture);
    elsewhere(&fixture, "feat", |git| {
        git(&["reset", "-q", "--hard", "HEAD^"]);
        git(&["push", "-q", "--force", "origin", "feat"]);
    });
    let kept = on_remote(&fixture, "feat");
    (fixture, kept)
}

fn assert_removed_stays_removed(replace: impl FnOnce(&Fixture)) {
    let (fixture, kept) = replaced_here_and_removed_there(replace);
    let how = How {
        push: true,
        ..How::default()
    };

    let (plan, outcome) = catchup(&fixture, how);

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
fn an_amended_copy_of_a_removed_commit_is_not_pushed() {
    assert_removed_stays_removed(|fixture| {
        write(fixture, "secret", "secret and more");
        fixture.git(&["commit", "-q", "-a", "--amend", "--no-edit"]);
    });
}

#[test]
fn a_removed_commit_that_was_reset_and_made_again_is_not_pushed() {
    assert_removed_stays_removed(|fixture| {
        fixture.git(&["reset", "-q", "--soft", "HEAD^"]);
        fixture.git(&["commit", "-q", "-m", "again"]);
    });
}

#[test]
fn a_filtered_copy_of_a_removed_commit_is_not_pushed() {
    assert_removed_stays_removed(|fixture| {
        fixture.git(&[
            "filter-branch",
            "-f",
            "--msg-filter",
            "sed s/^/x-/",
            "HEAD~1..HEAD",
        ]);
    });
}

#[test]
fn an_amend_of_a_commit_that_nobody_removed_is_pushed() {
    let fixture = feature();
    commit_text(&fixture, "more", "more");
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    let how = How {
        push: true,
        ..How::default()
    };

    let (_, outcome) = catchup(&fixture, how);

    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(on_remote(&fixture, "feat"), head(&fixture));
}

#[test]
fn an_amend_after_a_forced_push_of_the_user_is_pushed() {
    let fixture = feature();
    fixture.git(&["commit", "-q", "--amend", "-m", "amended"]);
    fixture.git(&["push", "-q", "--force", "origin", "feat"]);
    commit_text(&fixture, "more", "more");
    fixture.git(&["commit", "-q", "--amend", "-m", "amended again"]);
    let how = How {
        push: true,
        ..How::default()
    };

    let (_, outcome) = catchup(&fixture, how);

    assert_eq!(*done(&outcome), Pushed::Done);
    assert_eq!(on_remote(&fixture, "feat"), head(&fixture));
}
