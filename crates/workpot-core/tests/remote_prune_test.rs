#![allow(clippy::disallowed_methods)]

//! `--prune-local`: safe-only deletion of clones whose upstream repo disappeared.
//!
//! Every fixture lists at least two repos so the sync is not aborted by the empty-listing guard
//! and the prune step really runs; each "keep" test asserts the exact reason.

mod common;

use common::{
    CloneEnv, clone_env, git_cmd, git_in, git_out, gitlab_source, last_run_counts, listing_for,
    make_bare, remote_info, sync_and_prune,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use workpot_core::AppContext;
use workpot_core::infra::git;
use workpot_core::infra::remote_provider::{CommandOutput, CommandRunner, GhGlabProvider, Wanted};
use workpot_core::services::remote_catalog_sync::RemoteSyncSummary;
use workpot_core::services::remote_prune::{self, KeptClone, PruneReport};
use workpot_core::services::remotes::RemotePatch;

/// Clone every repo of `names`, then make `gone` disappear upstream (listing and direct lookup).
/// Returns the env and the catalog path of the gone repo's clone.
fn gone_env(names: &[&str], gone: &str) -> (CloneEnv, PathBuf) {
    assert!(
        names.len() >= 2,
        "a single-repo listing aborts before prune"
    );
    let e = clone_env(names);
    let mut gone_path = None;
    for n in names {
        let outcome = e.ctx.clone_remote(n).expect("clone");
        if *n == gone {
            gone_path = Some(outcome.local_path);
        }
    }
    let remaining: Vec<&str> = names.iter().copied().filter(|n| *n != gone).collect();
    let remaining_bares: Vec<PathBuf> = names
        .iter()
        .zip(&e.bares)
        .filter(|(n, _)| **n != gone)
        .map(|(_, b)| b.clone())
        .collect();
    e.api
        .set_listing(Ok(listing_for(&remaining, &remaining_bares)));
    e.api
        .missing
        .lock()
        .expect("missing")
        .insert(format!("acme/platform/{gone}"));
    (e, gone_path.expect("gone repo cloned"))
}

fn kept(path: &Path, reason: &str) -> Vec<KeptClone> {
    vec![KeptClone {
        path: path.display().to_string(),
        reason: reason.to_string(),
    }]
}

/// Run `prune_source` directly for source `acme` and return its report.
fn prune_report(e: &CloneEnv) -> PruneReport {
    let source = e
        .ctx
        .config()
        .expect("config")
        .remote("acme")
        .expect("source")
        .clone();
    remote_prune::prune_source(e.ctx.db(), e.api.as_ref(), &source, &|| true).expect("report")
}

/// Commit `f.txt` in `repo` and push it, leaving a clean tree that matches origin.
fn commit_and_push_file(repo: &Path, name: &str, content: &str) {
    std::fs::write(repo.join(name), content).expect("write");
    git_in(repo, &["add", name]);
    git_in(repo, &["commit", "-q", "-m", "add file"]);
    git_in(repo, &["push", "-q", "origin", "main"]);
}

/// `mutate` the `web` clone, sync, and assert the clone is kept for exactly `reason`.
fn assert_kept(mutate: impl FnOnce(&Path), reason: &str) {
    let (e, web) = gone_env(&["api", "web"], "web");
    mutate(&web);

    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.gone, 1, "{summary:?}");
    assert_eq!(summary.pruned, 0, "must keep ({reason}): {summary:?}");
    assert!(web.exists(), "kept clone must still be on disk ({reason})");
    assert_eq!(
        e.ctx.removed_upstream_paths().expect("flags"),
        HashSet::from([web.display().to_string()]),
        "kept clone is flagged as removed upstream"
    );

    let report = summary.prune_local.expect("asked for");
    assert_eq!(report.deleted, [""; 0]);
    assert_eq!(report.kept, kept(&web, reason));
}

/// `mutate` the `web` clone, sync, and assert it is deleted and forgotten.
fn assert_pruned(mutate: impl FnOnce(&Path)) {
    let (e, web) = gone_env(&["api", "web"], "web");
    mutate(&web);

    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.pruned, 1, "{summary:?}");
    assert!(!web.exists(), "safe clone must be deleted");
    assert_eq!(e.ctx.list_repos().expect("repos").len(), 1);
    assert!(e.ctx.removed_upstream_paths().expect("flags").is_empty());
}

// ---- happy path / opt-in ------------------------------------------------------------------

#[test]
fn prune_deletes_clean_pushed_clone_removed_upstream() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.gone, 1);
    assert_eq!(summary.pruned, 1);
    let report = PruneReport {
        deleted: vec![web.display().to_string()],
        ..PruneReport::default()
    };
    assert_eq!(summary.prune_local, Some(report));
    assert!(!web.exists());
    assert!(e.clone_root.join("api").exists());
    let repos = e.ctx.list_repos().expect("repos");
    assert_eq!(repos.len(), 1);
    assert!(e.ctx.removed_upstream_paths().expect("flags").is_empty());
    assert_eq!(last_run_counts(&e.ctx), (0, 1), "pruned count is recorded");
}

/// Every way to sync but the one with the option.
#[test]
fn no_other_sync_deletes_a_clone() {
    let syncs: [fn(&AppContext) -> RemoteSyncSummary; 4] = [
        |ctx| ctx.run_remote_catalog_sync(true).expect("sync remote"),
        |ctx| ctx.run_sync_full(true).expect("sync").remote,
        |ctx| ctx.run_sync_full(false).expect("panel of the tray").remote,
        |ctx| {
            let edits = ctx.config_edits();
            let summary = ctx.run_background_sync(edits, &|| true);
            summary.expect("timed sync").remote
        },
    ];
    for (number, sync) in syncs.into_iter().enumerate() {
        let (e, web) = gone_env(&["api", "web"], "web");
        e.ctx.config_mut().expect("config").remote_sync_ttl_minutes = 0;

        let summary = sync(&e.ctx);

        assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
        assert_eq!((summary.gone, summary.pruned), (1, 0), "sync {number}");
        assert_eq!(summary.prune_local, None);
        assert!(web.join(".git").is_dir(), "sync {number}");
        assert_eq!(
            e.ctx.removed_upstream_paths().expect("flags"),
            HashSet::from([web.display().to_string()])
        );
        // The option is not remembered, neither before nor after a run with it.
        assert_eq!(sync_and_prune(&e.ctx).pruned, 1);
        let api = e.clone_root.join("api");
        e.api.set_listing(Ok(listing_for(&["web"], &e.bares[1..])));
        e.api
            .missing
            .lock()
            .expect("missing")
            .insert("acme/platform/api".into());
        assert_eq!(sync(&e.ctx).pruned, 0, "sync {number}");
        assert!(api.join(".git").is_dir(), "sync {number}");
    }
}

#[test]
fn full_sync_with_the_option_deletes_too() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let summary = e.ctx.run_sync_full_and_prune(&|| true).expect("sync");
    assert_eq!(summary.remote.pruned, 1);
    assert!(!web.exists());
}

/// Otherwise nobody would tell the user which folders are gone.
#[test]
fn sync_that_fails_after_pruning_tells_what_it_has_deleted() {
    let (e, web) = gone_env(&["api", "web", "tool"], "web");
    let code = e.dir.path().join("code");
    std::fs::create_dir(&code).expect("mkdir");
    git_in(&code, &["init", "-q", "-b", "main"]);
    {
        let mut config = e.ctx.config_mut().expect("config");
        config.watch_roots = vec![code];
        config.limits.max_repos = 2;
    }

    let error = e.ctx.run_sync_full_and_prune(&|| true).expect_err("cap");

    assert!(!web.exists());
    let message = error.to_string();
    let deleted = format!("deleted: {}", web.display());
    assert!(message.contains(&deleted), "{message}");
    assert!(message.contains("sync cap exceeded"), "{message}");
}

/// Whoever ends the command does not expect folders to go after that.
#[test]
fn nothing_is_deleted_once_the_sync_is_given_up() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let summary = e
        .ctx
        .run_remote_catalog_sync_and_prune(&|| false)
        .expect("sync");
    assert_eq!((summary.gone, summary.pruned), (1, 0));
    assert!(web.join(".git").is_dir());
    let reason = "its remote source was changed meanwhile, or the sync was given up";
    let report = summary.prune_local.expect("asked for");
    assert_eq!(report.kept, kept(&web, reason));
}

/// An older version had a setting that made every sync delete clones.
#[test]
fn config_with_the_old_setting_works_and_deletes_nothing() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let path = e.ctx.config_path().to_path_buf();
    let text = std::fs::read_to_string(&path).expect("read");
    let old = text.replace(
        "clone_policy = \"manual\"\n",
        "clone_policy = \"manual\"\nprune_removed = true # mine\n",
    );
    assert_ne!(old, text);
    std::fs::write(&path, &old).expect("write");
    let ctx = AppContext::open_with_paths(path.clone(), e.dir.path().join("workpot.db"))
        .expect("open")
        .with_remote_api(e.api.clone());

    let summary = ctx.run_sync_full(true).expect("sync").remote;

    assert_eq!((summary.gone, summary.pruned), (1, 0));
    assert!(web.join(".git").is_dir());
    assert_eq!(ctx.config_problem(), None);
    ctx.remotes_set(
        "acme",
        RemotePatch {
            include_archived: Some(false),
            ..RemotePatch::default()
        },
    )
    .expect("set");
    let now = std::fs::read_to_string(&path).expect("read");
    assert_eq!(
        now,
        old.replace(
            "# mine\ninclude_archived = true\n",
            "# mine\ninclude_archived = false\n"
        )
    );
}

#[test]
fn gone_repo_without_local_clone_is_forgotten() {
    let e = clone_env(&["api", "web"]);
    e.api.set_listing(Ok(listing_for(&["api"], &e.bares[..1])));
    e.ctx.run_remote_catalog_sync(true).expect("sync");
    let statuses = e.ctx.remote_source_statuses().expect("statuses");
    assert_eq!(statuses[0].gone_count, 0, "uncloned gone rows are purged");
    assert_eq!(statuses[0].repo_count, 1);
}

// ---- repo state guards (exact reasons) -------------------------------------------------------

#[test]
fn prune_keeps_clone_with_staged_changes() {
    assert_kept(
        |web| {
            std::fs::write(web.join("f.txt"), "x").expect("write");
            git_in(web, &["add", "f.txt"]);
        },
        "uncommitted changes",
    );
}

#[test]
fn prune_keeps_clone_with_unstaged_edit_of_tracked_file() {
    assert_kept(
        |web| {
            commit_and_push_file(web, "f.txt", "one");
            std::fs::write(web.join("f.txt"), "two").expect("edit");
        },
        "uncommitted changes",
    );
}

#[test]
fn prune_keeps_clone_with_untracked_files() {
    assert_kept(
        |web| std::fs::write(web.join("scratch.txt"), "x").expect("write"),
        "untracked files",
    );
}

#[test]
fn prune_keeps_clone_with_stash_entries() {
    assert_kept(
        |web| {
            commit_and_push_file(web, "f.txt", "one");
            std::fs::write(web.join("f.txt"), "two").expect("edit");
            git_in(web, &["stash", "push", "-q"]);
            // Tree is clean again; only the stash entry is left to lose.
        },
        "stash entries",
    );
}

#[test]
fn prune_keeps_clone_with_unpushed_commits() {
    assert_kept(
        |web| git_in(web, &["commit", "--allow-empty", "-m", "local only", "-q"]),
        "branch main has 1 unpushed commit(s)",
    );
}

#[test]
fn prune_keeps_clone_with_local_branch_without_upstream() {
    assert_kept(
        |web| git_in(web, &["branch", "wip"]),
        "branch wip has no upstream",
    );
}

#[test]
fn prune_keeps_clone_with_detached_head_on_an_unpushed_commit() {
    assert_kept(
        |web| {
            git_in(web, &["checkout", "-q", "--detach"]);
            git_in(
                web,
                &["commit", "--allow-empty", "-m", "detached work", "-q"],
            );
        },
        "detached HEAD at a commit not on any remote branch",
    );
}

#[test]
fn prune_keeps_clone_with_an_unpushed_local_tag() {
    assert_kept(
        |web| {
            // The tagged commit is on no branch, so branch checks alone would not notice it.
            git_in(web, &["checkout", "-q", "--detach"]);
            git_in(web, &["commit", "--allow-empty", "-m", "tagged work", "-q"]);
            git_in(web, &["tag", "keepme"]);
            git_in(web, &["checkout", "-q", "main"]);
        },
        "local tag keepme is not on any remote branch",
    );
}

#[test]
fn prune_keeps_clone_with_a_committed_gitmodules_file() {
    assert_kept(
        |web| {
            commit_and_push_file(
                web,
                ".gitmodules",
                "[submodule \"x\"]\n\tpath = x\n\turl = ./x\n",
            );
        },
        "has submodules",
    );
}

#[test]
fn prune_keeps_clone_with_populated_git_modules_dir() {
    assert_kept(
        |web| std::fs::create_dir_all(web.join(".git/modules/dep")).expect("modules"),
        "has submodules",
    );
}

#[test]
fn prune_keeps_clone_with_linked_worktrees() {
    assert_kept(
        |web| {
            let outside = web
                .parent()
                .and_then(Path::parent)
                .expect("tempdir")
                .join("linked-wt");
            git_in(
                web,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat",
                    &outside.display().to_string(),
                ],
            );
        },
        "has linked worktrees",
    );
}

// ---- things that must NOT block deletion ------------------------------------------------------

#[test]
fn prune_deletes_a_detached_head_that_is_already_on_a_remote_branch() {
    assert_pruned(|web| git_in(web, &["checkout", "-q", "--detach", "origin/main"]));
}

#[test]
fn prune_deletes_a_clone_whose_tags_are_all_on_a_remote_branch() {
    assert_pruned(|web| {
        git_in(web, &["tag", "v1"]);
        git_in(web, &["tag", "-a", "v2", "-m", "annotated"]);
    });
}

// ---- fail-closed arms: a check that cannot run must keep the clone --------------------------

#[test]
fn prune_keeps_clone_when_the_dirty_check_cannot_read_the_index() {
    // A garbage index makes the libgit2 status call fail; "unknown" must mean keep. The dirty,
    // untracked and operation checks share that call, so the first one (dirty) reports it; flipping
    // any of them to fail-open changes the reason or deletes the clone.
    assert_kept(
        |web| std::fs::write(web.join(".git/index"), b"not an index").expect("corrupt index"),
        "uncommitted changes",
    );
}

#[test]
fn prune_keeps_clone_when_a_dangling_origin_head_hides_the_remote_tips() {
    // `origin/HEAD` pointing at a deleted branch (renamed default branch) makes the remote tips
    // unresolvable: neither detached HEAD nor tags can be proven pushed.
    let dangle = |web: &Path| {
        std::fs::write(
            web.join(".git/refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/renamed-away\n",
        )
        .expect("dangle origin/HEAD");
    };
    assert_kept(dangle, "could not verify local tags are pushed");
    assert_kept(
        |web| {
            git_in(web, &["checkout", "-q", "--detach", "origin/main"]);
            dangle(web);
        },
        "could not verify detached HEAD is pushed",
    );
}

#[test]
fn prune_keeps_clone_when_the_submodule_check_cannot_read_git_modules() {
    // `.git/modules` that is a regular file: read_dir fails with ENOTDIR, not NotFound.
    assert_kept(
        |web| std::fs::write(web.join(".git/modules"), "not a dir").expect("modules file"),
        "could not verify submodules",
    );
}

// ---- ancestry side of "already on a remote branch" -----------------------------------------

/// Push a second commit so the remote tip is strictly ahead of the first (seed) commit.
fn advance_remote(web: &Path) {
    commit_and_push_file(web, "second.txt", "two");
}

#[test]
fn prune_deletes_a_detached_head_on_an_ancestor_of_a_remote_tip() {
    assert_pruned(|web| {
        advance_remote(web);
        git_in(web, &["checkout", "-q", "--detach", "HEAD~1"]);
    });
}

#[test]
fn prune_deletes_a_clone_whose_tag_is_an_ancestor_of_a_remote_tip() {
    assert_pruned(|web| {
        advance_remote(web);
        git_in(web, &["tag", "v0", "HEAD~1"]);
        git_in(web, &["tag", "-a", "v0-annotated", "-m", "old", "HEAD~1"]);
    });
}

#[test]
fn prune_keeps_a_detached_head_that_diverged_from_an_advanced_remote_tip() {
    // The remote tip is ahead, but the detached commit is a sibling of it, not an ancestor.
    assert_kept(
        |web| {
            advance_remote(web);
            git_in(web, &["checkout", "-q", "--detach", "HEAD~1"]);
            git_in(web, &["commit", "--allow-empty", "-m", "side work", "-q"]);
        },
        "detached HEAD at a commit not on any remote branch",
    );
}

#[test]
fn prune_keeps_a_tag_on_a_commit_that_diverged_from_an_advanced_remote_tip() {
    assert_kept(
        |web| {
            advance_remote(web);
            git_in(web, &["checkout", "-q", "--detach", "HEAD~1"]);
            git_in(web, &["commit", "--allow-empty", "-m", "side work", "-q"]);
            git_in(web, &["tag", "side"]);
            git_in(web, &["checkout", "-q", "main"]);
        },
        "local tag side is not on any remote branch",
    );
}

// ---- tags that do not point at a commit ------------------------------------------------------

#[test]
fn prune_ignores_tags_on_trees_and_blobs() {
    // No history hangs off a tag of a tree/blob, so it must not block deletion.
    assert_pruned(|web| {
        let tree = git_out(web, &["rev-parse", "HEAD^{tree}"]);
        git_in(web, &["tag", "tree-tag", &tree]);
        git_in(
            web,
            &[
                "tag",
                "-a",
                "-m",
                "annotated tree",
                "tree-tag-annotated",
                &tree,
            ],
        );
        std::fs::write(web.join("blob-src.txt"), "blob body").expect("write");
        let blob = git_out(web, &["hash-object", "-w", "blob-src.txt"]);
        std::fs::remove_file(web.join("blob-src.txt")).expect("rm");
        git_in(web, &["tag", "blob-tag", &blob]);
    });
}

#[test]
fn find_unpushed_tag_skips_non_commit_tags_but_fails_on_an_unreadable_object() {
    let (_e, web) = gone_env(&["api", "web"], "web");
    let tree = git_out(&web, &["rev-parse", "HEAD^{tree}"]);
    git_in(&web, &["tag", "tree-tag", &tree]);
    git_in(&web, &["tag", "-a", "-m", "x", "tree-tag-annotated", &tree]);
    assert_eq!(
        git::find_unpushed_tag(&web).expect("tree tags are skipped"),
        None
    );

    // A tag ref whose object is missing from the object database cannot be classified.
    let ghost = "1234567890123456789012345678901234567890";
    std::fs::write(web.join(".git/refs/tags/ghost"), format!("{ghost}\n")).expect("ghost tag");
    assert!(
        git::find_unpushed_tag(&web).is_err(),
        "unknown object must not be skipped"
    );
}

#[test]
fn prune_keeps_clone_with_a_tag_whose_object_is_missing() {
    assert_kept(
        |web| {
            let ghost = "1234567890123456789012345678901234567890";
            std::fs::write(web.join(".git/refs/tags/ghost"), format!("{ghost}\n"))
                .expect("ghost tag");
        },
        "could not verify local tags are pushed",
    );
}

// ---- unreadable linked worktree entries --------------------------------------------------------

#[test]
fn prune_keeps_clone_with_an_unreadable_linked_worktree_entry() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let linked = e.dir.path().join("linked-gone");
    git_in(
        &web,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            &linked.display().to_string(),
        ],
    );
    // The branch is not what is under test; keep it from adding its own blocker.
    git_in(&web, &["push", "-q", "-u", "origin", "feat"]);
    // The checkout vanishes (moved/deleted) but git's admin entry stays behind.
    std::fs::remove_dir_all(&linked).expect("remove linked checkout");

    let listing = git::list_worktrees(&web).expect("list");
    assert!(listing.paths.is_empty(), "{listing:?}");
    assert_eq!(listing.unreadable, 1, "{listing:?}");

    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.gone, 1, "{summary:?}");
    assert_eq!(summary.pruned, 0, "{summary:?}");
    assert!(web.exists());
    assert_eq!(
        summary.prune_local.expect("asked for").kept,
        kept(&web, "could not read linked worktree entries")
    );
}

// ---- merge / rebase in progress and conflicts ---------------------------------------------------

/// Run `git <args>` in `dir` and assert it fails (a conflicting merge/rebase/stash pop).
fn git_in_expecting_conflict(dir: &Path, args: &[&str]) {
    let status = git_cmd()
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        !status.status.success(),
        "git {args:?} should have conflicted"
    );
}

/// Leave `web` clean and fully pushed except for a stopped merge whose only trace is the
/// merge state plus conflicted `f.txt`.
fn start_conflicting_merge(web: &Path) {
    commit_and_push_file(web, "f.txt", "ours");
    git_in(web, &["checkout", "-q", "-b", "other", "HEAD~1"]);
    std::fs::write(web.join("f.txt"), "theirs").expect("write");
    git_in(web, &["add", "f.txt"]);
    git_in(web, &["commit", "-q", "-m", "theirs"]);
    git_in(web, &["checkout", "-q", "main"]);
    git_in_expecting_conflict(web, &["merge", "other"]);
    // `other` was only the merge source; with it gone, no branch/stash blocker can interfere.
    git_in(web, &["branch", "-q", "-D", "other"]);
}

#[test]
fn prune_keeps_clone_in_the_middle_of_a_conflicted_merge() {
    assert_kept(
        start_conflicting_merge,
        "repository is in the middle of an operation (merge)",
    );
}

#[test]
fn prune_keeps_clone_with_conflicted_files_even_without_an_operation_in_progress() {
    // A conflicted `stash pop` leaves conflict entries but no merge/rebase state.
    assert_kept(
        |web| {
            commit_and_push_file(web, "f.txt", "base");
            std::fs::write(web.join("f.txt"), "stashed").expect("edit");
            git_in(web, &["stash", "push", "-q"]);
            commit_and_push_file(web, "f.txt", "upstream moved");
            git_in_expecting_conflict(web, &["stash", "pop"]);
            git_in(web, &["stash", "drop", "-q"]);
        },
        "has conflicted files",
    );
}

#[test]
fn prune_keeps_clone_stopped_in_a_conflicted_rebase() {
    assert_kept(
        |web| {
            commit_and_push_file(web, "f.txt", "ours");
            git_in(web, &["checkout", "-q", "-b", "other", "HEAD~1"]);
            std::fs::write(web.join("f.txt"), "theirs").expect("write");
            git_in(web, &["add", "f.txt"]);
            git_in(web, &["commit", "-q", "-m", "theirs"]);
            git_in_expecting_conflict(web, &["rebase", "main"]);
        },
        "repository is in the middle of an operation (rebase)",
    );
}

#[test]
fn prune_deletes_a_clone_whose_merge_was_completed_and_pushed() {
    assert_pruned(|web| {
        commit_and_push_file(web, "f.txt", "ours");
        git_in(web, &["checkout", "-q", "-b", "other", "HEAD~1"]);
        std::fs::write(web.join("g.txt"), "theirs").expect("write");
        git_in(web, &["add", "g.txt"]);
        git_in(web, &["commit", "-q", "-m", "theirs"]);
        git_in(web, &["checkout", "-q", "main"]);
        git_in(web, &["merge", "-q", "--no-edit", "other"]);
        git_in(web, &["branch", "-q", "-d", "other"]);
        git_in(web, &["push", "-q", "origin", "main"]);
    });
}

#[test]
fn prune_deletes_a_clone_whose_conflict_was_resolved_and_pushed() {
    assert_pruned(|web| {
        start_conflicting_merge(web);
        std::fs::write(web.join("f.txt"), "resolved").expect("resolve");
        git_in(web, &["add", "f.txt"]);
        git_in(web, &["commit", "-q", "--no-edit"]);
        git_in(web, &["push", "-q", "origin", "main"]);
    });
}

// ---- placement guards ---------------------------------------------------------------------------

/// Hand-clone `web` to `target`, register it, then make `web` disappear upstream.
fn hand_cloned_gone_env(
    clone_api_first: bool,
    target: impl FnOnce(&CloneEnv) -> PathBuf,
) -> (CloneEnv, PathBuf) {
    let e = clone_env(&["api", "web"]);
    if clone_api_first {
        e.ctx.clone_remote("api").expect("clone api");
    }
    let target = target(&e);
    std::fs::create_dir_all(target.parent().expect("parent")).expect("parent dir");
    let status = git_cmd()
        .args(["clone", "-q"])
        .arg(&e.bares[1])
        .arg(&target)
        .status()
        .expect("hand clone");
    assert!(status.success());
    let registered = e.ctx.register_manual(&target).expect("register").path;
    e.ctx.run_local_catalog_sync().expect("local sync");
    let remote_only: Vec<_> = e
        .ctx
        .list_remote_only()
        .expect("remote only")
        .into_iter()
        .map(|r| r.full_path)
        .collect();
    assert!(
        !remote_only.contains(&"acme/platform/web".to_string()),
        "hand clone is recognised as cloned: {remote_only:?}"
    );

    e.api.set_listing(Ok(listing_for(&["api"], &e.bares[..1])));
    e.api
        .missing
        .lock()
        .expect("missing")
        .insert("acme/platform/web".into());
    (e, registered)
}

fn assert_hand_clone_kept(e: &CloneEnv, path: &Path) {
    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.pruned, 0, "{summary:?}");
    assert!(path.join(".git").is_dir(), "hand clone must survive");
    assert_eq!(
        e.ctx.removed_upstream_paths().expect("flags"),
        HashSet::from([path.display().to_string()])
    );
    assert_eq!(
        summary.prune_local.expect("asked for").kept,
        kept(path, "outside the source clone_root")
    );
}

#[test]
fn prune_never_deletes_a_clone_outside_the_source_clone_root() {
    let (e, path) = hand_cloned_gone_env(true, |e| e.dir.path().join("elsewhere/web"));
    assert_hand_clone_kept(&e, &path);
}

#[test]
fn prune_never_deletes_the_clone_root_itself() {
    // The clone root is the checkout: nothing may be deleted, not even a clean pushed one.
    // (`api` stays uncloned so the root dir is free for `git clone`.)
    let (e, path) = hand_cloned_gone_env(false, |e| e.clone_root.clone());
    assert_hand_clone_kept(&e, &path);
}

#[test]
fn every_clone_of_a_deleted_repo_is_in_the_report() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let elsewhere = e.dir.path().join("elsewhere");
    let url = e.bares[1].to_str().expect("utf8");
    let target = elsewhere.to_str().expect("utf8");
    git_in(e.dir.path(), &["clone", "-q", url, target]);
    let elsewhere = e.ctx.register_manual(&elsewhere).expect("register").path;
    e.ctx.run_local_catalog_sync().expect("attach");

    let report = sync_and_prune(&e.ctx).prune_local.expect("asked for");

    assert_eq!(report.deleted, [web.display().to_string()]);
    assert_eq!(
        report.kept,
        kept(&elsewhere, "outside the source clone_root")
    );
}

/// A folder that is only half gone must not pass for one that was kept as it is.
#[test]
fn clone_that_cannot_be_deleted_is_reported_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let (e, web) = gone_env(&["api", "web"], "web");
    let locked = web.join(".git/objects");
    let set_mode = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).expect("chmod");
    };
    set_mode(0o500);
    if std::fs::write(locked.join("probe"), "").is_ok() {
        return; // Root may write everywhere.
    }

    let summary = sync_and_prune(&e.ctx);

    set_mode(0o700);
    assert_eq!(summary.pruned, 0);
    let report = summary.prune_local.expect("asked for");
    assert_eq!(report.kept.len(), 1);
    let reason = &report.kept[0].reason;
    assert!(reason.contains("only a part of it"), "{reason}");
}

// ---- host confirmation ----------------------------------------------------------------------------

#[test]
fn prune_keeps_and_unflags_a_repo_the_host_still_lists() {
    // Listing glitch: absent from the listing, but the direct lookup still finds it.
    let (e, web) = gone_env(&["api", "web"], "web");
    e.ctx.run_remote_catalog_sync(true).expect("mark gone");
    assert_eq!(e.ctx.removed_upstream_paths().expect("flags").len(), 1);
    e.api.missing.lock().expect("missing").clear();

    let report = prune_report(&e);
    assert_eq!(report.deleted.len(), 0);
    assert_eq!(report.kept, kept(&web, "still exists upstream"));
    assert!(web.exists());
    assert!(
        e.ctx.removed_upstream_paths().expect("flags").is_empty(),
        "confirmed-present repo is no longer flagged"
    );
    let status = &e.ctx.remote_source_statuses().expect("statuses")[0];
    assert_eq!((status.repo_count, status.gone_count), (2, 0));
}

#[test]
fn prune_never_deletes_when_host_lookup_fails() {
    let (e, web) = gone_env(&["api", "web"], "web");
    // Listing says gone, but the direct lookup errors (not a 404): must keep.
    e.api.missing.lock().expect("missing").clear();
    e.api
        .exists_error
        .lock()
        .expect("exists_error")
        .insert("acme/platform/web".into());

    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.gone, 1);
    assert_eq!(summary.pruned, 0);
    assert!(web.exists());
    assert_eq!(e.ctx.removed_upstream_paths().expect("flags").len(), 1);

    let report = prune_report(&e);
    assert_eq!(report.kept.len(), 1, "{report:?}");
    assert_eq!(report.kept[0].path, web.display().to_string());
    assert!(report.kept[0].reason.contains("boom"), "{report:?}");
}

#[test]
fn prune_drops_the_catalog_row_when_the_checkout_is_already_gone_from_disk() {
    let (e, web) = gone_env(&["api", "web"], "web");
    std::fs::remove_dir_all(&web).expect("rm checkout");

    let summary = sync_and_prune(&e.ctx);
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.pruned, 1, "{summary:?}");
    assert_eq!(e.ctx.list_repos().expect("repos").len(), 1);
    assert!(e.ctx.removed_upstream_paths().expect("flags").is_empty());
    let report = PruneReport {
        missing: vec![web.display().to_string()],
        ..PruneReport::default()
    };
    assert_eq!(summary.prune_local, Some(report), "nothing was deleted");
}

#[test]
fn clone_on_a_disk_that_is_not_mounted_is_not_deleted() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let unmounted = e.dir.path().join("unmounted");
    std::fs::rename(&e.clone_root, &unmounted).expect("unmount");

    let summary = sync_and_prune(&e.ctx);

    let reason = "its folder is missing, and not under a clone_root that is there";
    assert_eq!(summary.pruned, 0);
    let report = summary.prune_local.expect("asked for");
    assert_eq!((report.deleted.len(), report.kept), (0, kept(&web, reason)));
    std::fs::rename(&unmounted, &e.clone_root).expect("mount");
    assert!(e.ctx.removed_upstream_paths().expect("flags").len() == 1);
}

#[test]
fn prune_keeps_clone_with_another_repo_in_an_ignored_folder() {
    for (init, folder) in [
        (&["init", "-q"][..], "sub/deep"),
        (&["init", "-q", "--bare"], "sub/mirror"),
    ] {
        assert_kept(
            |web| {
                commit_and_push_file(web, ".gitignore", "sub/\n");
                let inner = web.join(folder);
                std::fs::create_dir_all(&inner).expect("mkdir");
                git_in(&inner, init);
            },
            &format!("another repo is inside it: {folder}"),
        );
    }
}

#[test]
fn prune_deletes_ignored_files_and_does_not_follow_links_out_of_the_clone() {
    let (e, web) = gone_env(&["api", "web"], "web");
    commit_and_push_file(&web, ".gitignore", "build/\n");
    std::fs::create_dir_all(web.join("build/deep")).expect("mkdir");
    std::fs::write(web.join("build/deep/out"), "x").expect("write");
    let api = e.clone_root.join("api");
    std::os::unix::fs::symlink(&api, web.join("build/link")).expect("link");

    assert_eq!(sync_and_prune(&e.ctx).pruned, 1);

    assert!(!web.exists());
    assert!(api.join(".git").is_dir());
}

#[test]
fn prune_keeps_clone_with_changes_that_git_was_told_not_to_see() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        assert_kept(
            |web| {
                commit_and_push_file(web, "f.txt", "one");
                git_in(web, &["update-index", flag, "f.txt"]);
                std::fs::write(web.join("f.txt"), "mine").expect("edit");
            },
            "git was told not to look for changes of some files (sparse checkout, skip-worktree or \
             assume-unchanged)",
        );
    }
}

#[test]
fn prune_keeps_clone_whose_branches_track_only_each_other() {
    assert_kept(
        |web| {
            git_in(web, &["checkout", "-q", "-b", "a"]);
            git_in(web, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
            git_in(web, &["branch", "-q", "--track", "b", "a"]);
            git_in(web, &["branch", "-q", "--set-upstream-to", "b", "a"]);
        },
        "branch a is not on any remote branch",
    );
}

#[test]
fn prune_keeps_clone_with_commits_that_only_another_ref_holds() {
    for name in ["wip/x", "stash-backup/x"] {
        assert_kept(
            |web| {
                git_in(web, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
                git_in(web, &["update-ref", &format!("refs/{name}"), "HEAD"]);
                git_in(web, &["reset", "-q", "--hard", "origin/main"]);
            },
            &format!("ref {name} is not on any remote branch"),
        );
    }
}

#[test]
fn clones_that_cannot_be_looked_up_are_an_error() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let break_lookup = "ALTER TABLE project_remotes RENAME TO hidden";
    let source = e.ctx.config().expect("config").remote("acme").cloned();
    let db = e.ctx.db();
    db.with_write(|conn| Ok(conn.execute_batch(break_lookup)?))
        .expect("break");

    let report = remote_prune::prune_source(db, e.api.as_ref(), &source.expect("source"), &|| true);

    assert!(report.is_err(), "{report:?}");
    assert!(web.join(".git").is_dir());
}

#[test]
fn prune_only_touches_clones_of_its_own_source() {
    let e = clone_env(&["api", "web"]);
    let remotes_dir = e.dir.path().join("remotes");
    let tool = make_bare(&remotes_dir, "tool");
    let tool2 = make_bare(&remotes_dir, "tool2");
    let beta_root = e.dir.path().join("clones-beta");
    e.ctx
        .remotes_add(gitlab_source("beta", "beta/tools", &beta_root))
        .expect("add beta");
    let beta_listing = |bares: &[&PathBuf]| {
        bares
            .iter()
            .map(|b| {
                let name = b.file_stem().and_then(|n| n.to_str()).expect("name");
                remote_info(&format!("beta/tools/{name}"), &b.display().to_string())
            })
            .collect::<Vec<_>>()
    };
    e.api
        .set_listing_for("beta", Ok(beta_listing(&[&tool, &tool2])));
    e.ctx.run_remote_catalog_sync(true).expect("index both");

    let web = e.ctx.clone_remote("web").expect("clone web").local_path;
    let beta_tool = e
        .ctx
        .clone_remote("beta:beta/tools/tool")
        .expect("clone tool")
        .local_path;

    // Both clones lose their upstream repo.
    e.api.set_listing(Ok(listing_for(&["api"], &e.bares[..1])));
    e.api.set_listing_for("beta", Ok(beta_listing(&[&tool2])));
    {
        let mut missing = e.api.missing.lock().expect("missing");
        missing.insert("acme/platform/web".into());
        missing.insert("beta/tools/tool".into());
    }

    let summary = e.ctx.run_remote_catalog_sync(true).expect("sync");
    assert_eq!(summary.errors, 0, "{:?}", summary.source_errors);
    assert_eq!(summary.gone, 2, "{summary:?}");
    let report = prune_report(&e);
    assert_eq!(report.deleted, [web.display().to_string()]);
    assert_eq!(report.kept, []);
    assert!(!web.exists(), "acme prunes its own clone");
    assert!(beta_tool.exists(), "and none of beta");
    assert_eq!(
        e.ctx.removed_upstream_paths().expect("flags"),
        HashSet::from([beta_tool.display().to_string()])
    );

    // Pruning `acme` again must neither act on nor even report beta's gone clone.
    assert_eq!(prune_report(&e), PruneReport::default());
    assert!(beta_tool.exists());

    assert_eq!(sync_and_prune(&e.ctx).pruned, 1);
    assert!(!beta_tool.exists(), "a sync prunes every source");
}

// ---- what a host in trouble answers --------------------------------------------------------------

/// Answer of `glab`: standard output, or the error output of a call that fails.
type Answer = Result<String, &'static str>;

/// Plays `glab` for a host that listed `api` and `web` before. `None` stands for a call that ran
/// into its time limit.
struct Glab {
    listing: Option<Answer>,
    lookup: Option<Answer>,
    user: Option<Answer>,
}

impl CommandRunner for Glab {
    fn run(&self, _: &str, args: &[String], _: Wanted<'_>) -> std::io::Result<CommandOutput> {
        let answer = match args.last().map(String::as_str) {
            Some(endpoint) if endpoint.starts_with("groups/") => &self.listing,
            Some(endpoint) if endpoint.starts_with("projects/") => &self.lookup,
            Some("user") => &self.user,
            other => panic!("unexpected call: {other:?}"),
        };
        match answer {
            None => Err(std::io::ErrorKind::TimedOut.into()),
            Some(Ok(stdout)) => Ok(CommandOutput {
                success: true,
                stdout: stdout.clone(),
                stderr: String::new(),
            }),
            Some(Err(stderr)) => Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: stderr.to_string(),
            }),
        }
    }
}

const NOT_FOUND: &str = "glab: 404 Project Not Found (HTTP 404)";

/// Neither says that a repo was deleted.
fn answers_in_trouble() -> Vec<(&'static str, Option<Answer>)> {
    vec![
        ("time limit", None),
        (
            "unreachable",
            Some(Err("dial tcp: lookup git.example.com: no such host")),
        ),
        (
            "refused",
            Some(Err("dial tcp: connect: connection refused")),
        ),
        ("401", Some(Err("glab: 401 Unauthorized (HTTP 401)"))),
        ("403", Some(Err("glab: 403 Forbidden (HTTP 403)"))),
        (
            "500",
            Some(Err("glab: 500 Internal Server Error (HTTP 500)")),
        ),
        ("502", Some(Err("glab: Bad Gateway (HTTP 502)"))),
        ("503", Some(Err("glab: Service Unavailable (HTTP 503)"))),
        (
            "no login",
            Some(Err("To get started, please run: glab auth login")),
        ),
    ]
}

/// Prunes with the answers of `glab`, which gets the listing without `web`. Returns the report and
/// whether `web` is still there.
fn prune_with(glab: impl FnOnce(String) -> Glab) -> (RemoteSyncSummary, bool, String) {
    let (e, web) = gone_env(&["api", "web"], "web");
    // Marked as gone by an earlier sync, so that only this run is in the way of a deletion.
    e.ctx.run_remote_catalog_sync(true).expect("mark as gone");
    let url = e.bares[0].display();
    let listing = format!(
        r#"[{{"path_with_namespace":"acme/platform/api","path":"api",
            "web_url":"https://git.example.com/acme/platform/api",
            "http_url_to_repo":"{url}","ssh_url_to_repo":"{url}"}}]"#
    );
    let provider = GhGlabProvider::with_runner(glab(listing));
    let ctx = AppContext::open_with_paths(
        e.ctx.config_path().to_path_buf(),
        e.dir.path().join("workpot.db"),
    )
    .expect("open")
    .with_remote_api(std::sync::Arc::new(provider));
    let summary = sync_and_prune(&ctx);
    let is_there = web.join(".git").is_dir();
    (summary, is_there, web.display().to_string())
}

#[test]
fn only_a_404_for_a_user_with_a_login_deletes() {
    let (summary, is_there, _) = prune_with(|listing| Glab {
        listing: Some(Ok(listing)),
        lookup: Some(Err(NOT_FOUND)),
        user: Some(Ok(r#"{"username":"me"}"#.into())),
    });
    assert_eq!((summary.pruned, is_there), (1, false), "{summary:?}");

    for (trouble, answer) in answers_in_trouble() {
        let (summary, is_there, web) = prune_with(|listing| Glab {
            listing: Some(Ok(listing)),
            lookup: answer.clone(),
            user: Some(Ok("{}".into())),
        });
        assert!(is_there, "{trouble} for the repo");
        assert_eq!(summary.pruned, 0);
        let report = summary.prune_local.expect("asked for");
        assert_eq!(report.kept.len(), 1, "{trouble}: {report:?}");
        assert_eq!(report.kept[0].path, web);

        // Without a login, a host answers 404 for each private repo.
        let (summary, is_there, _) = prune_with(|listing| Glab {
            listing: Some(Ok(listing)),
            lookup: Some(Err(NOT_FOUND)),
            user: answer,
        });
        assert!(is_there, "{trouble} for the user");
        assert_eq!(summary.pruned, 0);
    }
}

#[test]
fn listing_that_fails_or_is_not_complete_deletes_nothing() {
    let broken = [
        ("empty", Some(Ok("[]".to_string()))),
        ("nothing", Some(Ok(String::new()))),
        (
            "cut off",
            Some(Ok("[{\"path_with_namespace\":".to_string())),
        ),
        ("no repos", Some(Ok("[{\"message\":\"busy\"}]".to_string()))),
        ("404", Some(Err("glab: 404 Group Not Found (HTTP 404)"))),
    ];
    for (trouble, answer) in answers_in_trouble().into_iter().chain(broken) {
        let (summary, is_there, web) = prune_with(|_| Glab {
            listing: answer,
            lookup: Some(Err(NOT_FOUND)),
            user: Some(Ok("{}".into())),
        });
        assert!(is_there, "{trouble}");
        assert_eq!((summary.pruned, summary.errors), (0, 1), "{trouble}");
        let report = summary.prune_local.expect("asked for");
        assert_eq!(report.deleted, [""; 0]);
        let reason = "the repos of its remote source could not be listed";
        assert_eq!(report.kept, kept(Path::new(&web), reason), "{trouble}");
    }
}

/// The new host answers 404 for a repo that was never there.
#[test]
fn clone_is_kept_when_its_source_was_pointed_to_another_host() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let path = e.ctx.config_path().to_path_buf();
    let text = std::fs::read_to_string(&path).expect("read");
    let moved = text.replace("\"git.example.com\"", "\"new.example.com\"");
    assert_ne!(moved, text);
    std::fs::write(&path, moved).expect("write");

    let summary = sync_and_prune(&e.ctx);

    assert_eq!((summary.gone, summary.pruned), (1, 0));
    assert!(web.join(".git").is_dir());
    let report = summary.prune_local.expect("asked for");
    let reason = "it is not known to be a repo of new.example.com";
    assert_eq!(report.kept, kept(&web, reason));
}

#[test]
fn clone_of_a_fork_is_kept_when_only_its_upstream_is_gone() {
    let (e, web) = gone_env(&["api", "web"], "web");
    let fork = make_bare(&e.dir.path().join("remotes"), "fork");
    git_in(&web, &["remote", "rename", "origin", "upstream"]);
    git_in(
        &web,
        &["remote", "add", "origin", fork.to_str().expect("utf8")],
    );

    let summary = sync_and_prune(&e.ctx);

    assert_eq!((summary.gone, summary.pruned), (1, 0));
    assert!(web.join(".git").is_dir());
    let report = summary.prune_local.expect("asked for");
    assert_eq!(report.kept, kept(&web, "it is a clone of another repo"));
}
