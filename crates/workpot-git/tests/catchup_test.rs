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

        assert_eq!(skipped(&fixture), Skip::Changed(vec!["mine".into()]));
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
