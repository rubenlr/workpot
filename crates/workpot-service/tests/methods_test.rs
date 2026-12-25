#![allow(clippy::disallowed_methods)]

//! Every method through the client, with its main error. Running side by side is covered by
//! `sync_test.rs`.

mod common;
#[path = "../../workpot-core/tests/common/mod.rs"]
mod core_common;

use common::{Service, Workspace, git_repo};
use core_common::{FakeRemoteApi, git_in, git_out, gitlab_source, listing_for, make_bare};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use workpot_core::domain::config::{ClonePolicy, GitProtocol};
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::{ConvertResult, ConvertTarget, PreflightResult};
use workpot_service::protocol::{ErrorBody, RepoParams, SetAliasParams, error_code, problem_code};
use workpot_service::{ClientError, Limits};

const TRUE_LAUNCH_CMD: &str = "/usr/bin/true {path}";

fn config_text(workspace: &Workspace) -> String {
    fs::read_to_string(workspace.path("config.toml")).expect("config")
}

fn write_config(workspace: &Workspace, text: &str) {
    fs::write(workspace.path("config.toml"), text).expect("config");
}

/// Canonical, as the catalog stores it.
fn new_repo(workspace: &Workspace, name: &str) -> PathBuf {
    let path = workspace.path(name);
    git_repo(&path);
    path.canonicalize().expect("canonical path")
}

fn refused<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ErrorBody {
    match result {
        Err(ClientError::Service(error)) => error,
        other => panic!("expected an error from the service, got {other:?}"),
    }
}

fn refused_with<T: std::fmt::Debug>(result: Result<T, ClientError>, code: &str) -> ErrorBody {
    let error = refused(result);
    assert_eq!(error.code, code, "{error:?}");
    error
}

/// A service whose only remote source, `acme`, lists `names` and has them in its index.
struct Remote {
    workspace: Workspace,
    service: Service,
    api: Arc<FakeRemoteApi>,
}

fn remote_with(names: &[&str], policy: ClonePolicy) -> Remote {
    let workspace = Workspace::new();
    write_config(&workspace, &format!("launch_cmd = \"{TRUE_LAUNCH_CMD}\"\n"));
    let upstream = workspace.path("upstream");
    fs::create_dir(&upstream).expect("mkdir");
    let bares: Vec<PathBuf> = names
        .iter()
        .map(|name| make_bare(&upstream, name))
        .collect();
    let api = Arc::new(FakeRemoteApi::new(vec![Ok(listing_for(names, &bares))]));
    let state = workspace.open_state().with_remote_api(api.clone());
    let service = workspace.serve(state, Limits::default());

    let mut source = gitlab_source("acme", "acme/platform", &workspace.path("clones"));
    source.clone_policy = policy;
    let mut client = service.client();
    client.add_remote(&source).expect("add the source");
    assert_eq!(
        client.sync_remote().expect("index").indexed as usize,
        names.len()
    );
    Remote {
        workspace,
        service,
        api,
    }
}

#[test]
fn service_paths_names_the_files_in_use() {
    let workspace = Workspace::new();
    let service = workspace.start();

    let paths = service.client().paths().expect("paths");

    assert_eq!(paths.config, workspace.path("config.toml"));
    assert_eq!(paths.database, workspace.path("workpot.db"));
}

#[test]
fn config_get_returns_the_settings_in_use() {
    let workspace = Workspace::new();
    write_config(&workspace, "max_pinned = 9\n");
    let service = workspace.start();

    let config = service.client().config().expect("config");

    assert_eq!(config.max_pinned, 9);
}

#[test]
fn repos_are_added_and_removed() {
    let workspace = Workspace::new();
    // The core only updates keys that the file has, which is every key after `settings init`.
    write_config(&workspace, "excludes = []\n");
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut client = service.client();

    let added = client.add_repo(&repo).expect("add");
    assert_eq!(added.path, repo);
    assert_eq!(client.list_repos().expect("list"), [added]);

    let again = refused_with(client.add_repo(&repo), error_code::ALREADY_REGISTERED);
    assert_eq!(
        again.message,
        format!("repository already registered: {}", repo.display())
    );
    refused_with(
        client.add_repo(workspace.directory.path()),
        error_code::NOT_A_GIT_REPO,
    );
    refused_with(
        client.add_repo(&workspace.path("absent")),
        error_code::INVALID_PATH,
    );

    client.remove_repo(&repo).expect("remove");
    assert_eq!(client.list_repos().expect("list"), []);
    let config = config_text(&workspace);
    assert!(config.contains("sample/**"), "not excluded: {config}");
    let gone = refused_with(client.remove_repo(&repo), error_code::NOT_FOUND);
    assert_eq!(gone.detail.as_deref(), repo.to_str());
}

#[test]
fn relative_paths_are_refused_because_the_service_runs_elsewhere() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.client();
    let relative = Path::new("some/repo");
    let repo = || RepoParams {
        path: Some(relative.to_path_buf()),
        ..RepoParams::from("some/repo")
    };

    for result in [
        client.resolve_repo(repo()).map(|_| ()),
        client.add_tag(repo(), "work"),
        client.add_repo(relative).map(|_| ()),
        client.remove_repo(relative),
        client.mark_opened(relative),
        client.add_root(relative).map(|_| ()),
        client.remove_root(relative, false),
        client
            .convert_repo(relative, ConvertTarget::Bare, true)
            .map(|_| ()),
    ] {
        let error = refused_with(result, error_code::INVALID_PARAMS);
        assert!(error.message.contains("must be absolute"), "{error:?}");
    }
}

#[test]
fn wrong_params_are_an_error_and_keep_the_connection() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();
    let mut ask = |method: &str, params: serde_json::Value| {
        let request = json!({"protocol": 1, "id": 1, "method": method, "params": params});
        client.ask(&request.to_string())
    };

    for (method, params) in [
        ("repos.add", json!({})),
        ("repos.resolve", json!({"repo": 7})),
        ("tags.add", json!(["sample", "work"])),
        // A misspelled `dry_run` must not convert.
        (
            "repos.convert",
            json!({"path": "/a", "to": "bare", "dryrun": true}),
        ),
        ("roots.remove", json!({"path": "/a", "skipprune": true})),
    ] {
        let response = ask(method, params);
        assert_eq!(
            response["error"]["code"],
            error_code::INVALID_PARAMS,
            "{method}: {response}"
        );
    }
    assert_eq!(ask("repos.list", json!({}))["result"], json!({"repos": []}));
}

#[test]
fn repos_resolve_finds_a_repo_and_explains_failures() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "one/sample");
    let twin = new_repo(&workspace, "two/sample");
    let state = workspace.open_state();
    for path in [&repo, &twin] {
        state.register_manual(path).expect("register");
    }
    let key = repo.display().to_string();
    state.set_alias(&key, Some("mine")).expect("alias");
    drop(state);
    let service = workspace.start();
    let mut client = service.client();

    assert_eq!(client.resolve_repo("mine").expect("alias"), key);
    assert_eq!(client.resolve_repo(key.as_str()).expect("path"), key);

    let missing = refused_with(client.resolve_repo("absent"), error_code::NOT_FOUND);
    assert_eq!(missing.message, "repo not found: absent");

    let ambiguous = refused_with(client.resolve_repo("sample"), error_code::INVALID_INPUT);
    assert_eq!(
        ambiguous.message,
        format!(
            "error: ambiguous repo name 'sample'; matches:\n1. {}\n2. {}\n\
             use the full path from 'workpot list'",
            repo.display(),
            twin.display()
        )
    );
}

#[test]
fn repos_convert_previews_converts_and_explains_a_refusal() {
    let workspace = Workspace::new();
    let upstream = make_bare(workspace.directory.path(), "upstream");
    let repo = workspace.path("sample");
    git_in(
        workspace.directory.path(),
        &[
            "clone",
            "-q",
            upstream.to_str().expect("utf8"),
            repo.to_str().expect("utf8"),
        ],
    );
    let repo = repo.canonicalize().expect("canonical path");
    let service = workspace.start();
    let mut client = service.client();
    client.add_repo(&repo).expect("add");

    let preview = client
        .convert_repo(&repo, ConvertTarget::Bare, true)
        .expect("dry run");
    let ConvertResult::DryRun {
        preflight,
        resolved_paths,
    } = preview
    else {
        panic!("converted during a dry run: {preview:?}");
    };
    assert_eq!(preflight, PreflightResult::Ready);
    assert!(resolved_paths.iter().any(|(label, _)| label == "bare_repo"));
    assert!(repo.join(".git").is_dir(), "a dry run changes nothing");

    let converted = client
        .convert_repo(&repo, ConvertTarget::Bare, false)
        .expect("convert");
    let ConvertResult::Converted { from, to } = converted else {
        panic!("not converted: {converted:?}");
    };
    assert_eq!(from, repo);
    let paths: Vec<PathBuf> = client
        .list_repos()
        .expect("list")
        .into_iter()
        .map(|record| record.path)
        .collect();
    assert_eq!(paths, std::slice::from_ref(&to));

    let refusal = refused_with(
        client.convert_repo(&to, ConvertTarget::Bare, false),
        error_code::CONVERSION_PREFLIGHT,
    );
    assert_eq!(
        refusal.detail.as_deref(),
        Some("already bare, cannot convert to bare")
    );
}

#[test]
fn uncloned_repos_are_listed_cloned_and_then_ordinary() {
    let remote = remote_with(&["api", "web"], ClonePolicy::Manual);
    let mut client = remote.service.client();

    let uncloned = client.list_uncloned_repos().expect("uncloned");
    let names: Vec<&str> = uncloned.iter().map(|repo| repo.name.as_str()).collect();
    assert_eq!(names, ["api", "web"]);
    assert_eq!(
        client.resolve_repo("api").expect("planned path"),
        uncloned[0].clone_path.display().to_string()
    );

    let cloned = client.clone_repo("api").expect("clone");
    assert!(cloned.local_path.join(".git").is_dir());
    assert!(!cloned.already_cloned);
    assert!(client.clone_repo("api").expect("again").already_cloned);
    assert_eq!(client.list_uncloned_repos().expect("uncloned").len(), 1);
    assert_eq!(
        client.list_repos().expect("list")[0].path,
        cloned.local_path
    );

    let missing = refused_with(client.clone_repo("absent"), error_code::NOT_FOUND);
    assert_eq!(missing.detail.as_deref(), Some("absent"));

    let blocked = remote.workspace.path("clones/web");
    fs::create_dir_all(&blocked).expect("mkdir");
    fs::write(blocked.join("file"), "in the way").expect("file");
    refused_with(client.clone_repo("web"), error_code::CLONE_FAILED);
}

#[test]
fn failed_automatic_clones_are_one_problem_until_they_succeed() {
    let remote = remote_with(&["api", "web"], ClonePolicy::Manual);
    let mut client = remote.service.client();
    let upstream = remote.workspace.path("upstream");
    let elsewhere = remote.workspace.path("elsewhere");
    fs::rename(&upstream, &elsewhere).expect("break the remote");
    client
        .set_remote(
            "acme",
            RemotePatch {
                clone_policy: Some(ClonePolicy::Auto),
                ..RemotePatch::default()
            },
        )
        .expect("policy");
    let problems = |client: &mut workpot_service::Client| {
        client.status(common::HANG).expect("status").problems
    };

    client.sync_remote().expect("sync");

    let failed = problems(&mut client);
    let [problem] = failed.as_slice() else {
        panic!("one for the source: {failed:?}");
    };
    assert_eq!(problem.code, problem_code::CLONE_FAILED);
    let expected = "could not clone acme/platform/api of remote acme (and 1 more): ";
    assert!(problem.message.starts_with(expected), "{problem:?}");

    fs::rename(&elsewhere, &upstream).expect("mend the remote");
    client.sync_remote().expect("sync");
    assert_eq!(problems(&mut client), []);
}

#[test]
fn prepare_open_returns_the_folder_and_mark_opened_records_it() {
    let workspace = Workspace::new();
    write_config(&workspace, &format!("launch_cmd = \"{TRUE_LAUNCH_CMD}\"\n"));
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut client = service.client();
    client.add_repo(&repo).expect("add");

    let target = client.prepare_open("sample").expect("prepare");
    assert_eq!(target.path, repo);
    assert_eq!(target.folder, repo);
    assert_eq!(target.launch_cmd, TRUE_LAUNCH_CMD);
    let opened_at =
        |client: &mut workpot_service::Client| client.list_repos().expect("list")[0].last_opened_at;
    assert_eq!(opened_at(&mut client), None, "only prepared");

    client.mark_opened(&target.path).expect("mark");
    assert!(opened_at(&mut client).is_some());

    let missing = refused_with(client.prepare_open("absent"), error_code::NOT_FOUND);
    assert_eq!(missing.message, "repo not found: absent");
    refused_with(
        client.mark_opened(&workspace.path("absent")),
        error_code::NOT_FOUND,
    );
}

#[test]
fn prepare_open_clones_only_when_the_policy_allows_it() {
    let remote = remote_with(&["web"], ClonePolicy::Manual);
    let mut client = remote.service.client();

    let refusal = refused_with(client.prepare_open("web"), error_code::OPEN_FAILED);
    assert_eq!(
        refusal.message,
        "acme/platform/web is not cloned; clone it first (`workpot clone acme/platform/web`)"
    );

    let on_open = RemotePatch {
        clone_policy: Some(ClonePolicy::OnOpen),
        ..RemotePatch::default()
    };
    client.set_remote("acme", on_open).expect("policy");
    let target = client.prepare_open("web").expect("prepare");
    assert!(target.folder.join(".git").is_dir());
    client.mark_opened(&target.path).expect("mark");
}

#[test]
fn syncs_return_their_summaries() {
    let remote = remote_with(&["api"], ClonePolicy::Auto);
    let mut client = remote.service.client();
    let root = remote.workspace.path("code");
    git_repo(&root.join("sample"));
    client.add_root(&root).expect("add root");
    git_repo(&root.join("other"));

    let local = client.sync_local().expect("local");
    assert_eq!((local.added, local.removed), (1, 0));

    let listed_before = remote.api.calls();
    let summary = client.sync_remote().expect("remote");
    assert_eq!((summary.sources, summary.indexed), (1, 1));
    assert_eq!(remote.api.calls(), listed_before + 1, "ignores the TTL");

    let full = client.sync_full().expect("full");
    assert_eq!(full.remote.indexed, 1);
    assert_eq!(full.local.git_refreshed, 3);
}

#[test]
fn sync_beyond_the_repo_limit_has_its_own_code() {
    let workspace = Workspace::new();
    let root = workspace.path("code");
    git_repo(&root.join("one"));
    git_repo(&root.join("two"));
    write_config(
        &workspace,
        &format!(
            "watch_roots = [\"{}\"]\n[limits]\nmax_repos = 1\n",
            root.display()
        ),
    );
    let service = workspace.start();
    let mut client = service.client();

    for result in [
        client.sync_local().map(|_| ()),
        client.sync_full().map(|_| ()),
    ] {
        let error = refused_with(result, error_code::SYNC_CAP_EXCEEDED);
        assert_eq!(
            error.message,
            "local catalog sync cap exceeded: projected 2 repos (max 1)"
        );
    }
}

#[test]
fn remotes_are_listed_changed_and_removed() {
    let remote = remote_with(&["api"], ClonePolicy::Manual);
    let mut client = remote.service.client();
    let source = gitlab_source("acme", "acme/platform", &remote.workspace.path("clones"));

    let duplicate = refused_with(client.add_remote(&source), error_code::INVALID_INPUT);
    assert_eq!(
        duplicate.detail.as_deref(),
        Some("remote source \"acme\" already exists")
    );
    let mut invalid = source.clone();
    invalid.name = "not valid".to_string();
    refused_with(client.add_remote(&invalid), error_code::INVALID_CONFIG);

    let status = &client.list_remotes().expect("list")[0];
    assert_eq!((status.name.as_str(), status.repo_count), ("acme", 1));

    let protocol_after = |client: &mut workpot_service::Client, patch: RemotePatch| {
        client.set_remote("acme", patch).expect("set");
        client.config().expect("config").remotes[0].protocol
    };
    let pin = RemotePatch {
        protocol: Some(Some(GitProtocol::Ssh)),
        ..RemotePatch::default()
    };
    let unpin = RemotePatch {
        protocol: Some(None),
        ..RemotePatch::default()
    };
    let ssh = Some(GitProtocol::Ssh);
    assert_eq!(protocol_after(&mut client, pin), ssh);
    assert_eq!(protocol_after(&mut client, RemotePatch::default()), ssh);
    assert_eq!(protocol_after(&mut client, unpin), None);

    client.remove_remote("acme").expect("remove");
    assert_eq!(client.list_remotes().expect("list"), []);
    let gone = refused_with(client.remove_remote("acme"), error_code::NOT_FOUND);
    assert_eq!(gone.detail.as_deref(), Some("remote source \"acme\""));
    refused_with(
        client.set_remote("acme", RemotePatch::default()),
        error_code::NOT_FOUND,
    );
}

#[test]
fn excludes_are_listed_and_removed() {
    let workspace = Workspace::new();
    write_config(&workspace, "excludes = [\"**/old/**\"]\n");
    let service = workspace.start();
    let mut client = service.client();

    assert_eq!(client.list_excludes().expect("list"), ["**/old/**"]);
    client.remove_exclude("**/old/**").expect("remove");
    assert_eq!(client.list_excludes().expect("list"), Vec::<String>::new());
    assert!(!config_text(&workspace).contains("**/old/**"));

    refused_with(client.remove_exclude("**/old/**"), error_code::NOT_FOUND);
}

#[test]
fn roots_are_added_with_a_scan_and_removed_with_their_repos() {
    let workspace = Workspace::new();
    let root = workspace.path("code");
    git_repo(&root.join("sample"));
    let root = root.canonicalize().expect("canonical path");
    let service = workspace.start();
    let mut client = service.client();

    client.add_root(&root).expect("add");
    assert_eq!(
        client.list_roots().expect("list"),
        std::slice::from_ref(&root)
    );
    assert_eq!(client.list_repos().expect("scanned").len(), 1);
    refused_with(
        client.add_root(&root),
        error_code::WATCH_ROOT_ALREADY_EXISTS,
    );
    refused_with(
        client.add_root(&workspace.path("absent")),
        error_code::INVALID_PATH,
    );

    client.remove_root(&root, true).expect("remove");
    assert_eq!(client.list_repos().expect("kept").len(), 1);
    let gone = refused_with(
        client.remove_root(&root, false),
        error_code::WATCH_ROOT_NOT_FOUND,
    );
    assert_eq!(gone.detail.as_deref(), root.to_str());

    client.add_root(&root).expect("add again");
    client.remove_root(&root, false).expect("remove");
    assert_eq!(client.list_repos().expect("pruned"), []);
}

#[test]
fn roots_beyond_the_limit_have_their_own_code() {
    let workspace = Workspace::new();
    write_config(&workspace, "[limits]\nmax_watch_roots = 1\n");
    for name in ["a", "b"] {
        fs::create_dir(workspace.path(name)).expect("mkdir");
    }
    let service = workspace.start();
    let mut client = service.client();

    client.add_root(&workspace.path("a")).expect("first");
    let error = refused_with(
        client.add_root(&workspace.path("b")),
        error_code::LIMITS_EXCEEDED,
    );

    assert_eq!(
        error.detail.as_deref(),
        Some("watch root count would exceed max_watch_roots 1")
    );
}

#[test]
fn tags_are_added_listed_and_removed_by_repo_name() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut client = service.client();
    client.add_repo(&repo).expect("add");

    client.add_tag("sample", "work").expect("tag");
    assert_eq!(client.list_tags("sample").expect("tags"), ["work"]);

    let invalid = refused_with(client.add_tag("sample", "#x"), error_code::INVALID_INPUT);
    assert!(
        invalid
            .detail
            .expect("detail")
            .contains("must not contain '#'")
    );

    client.remove_tag("sample", "work").expect("untag");
    assert_eq!(
        client.list_tags("sample").expect("tags"),
        Vec::<String>::new()
    );
    for result in [
        client.add_tag("absent", "work"),
        client.remove_tag("absent", "work"),
        client.list_tags("absent").map(|_| ()),
    ] {
        refused_with(result, error_code::NOT_FOUND);
    }
}

#[test]
fn repos_are_pinned_up_to_the_limit() {
    let workspace = Workspace::new();
    write_config(&workspace, "max_pinned = 1\nmin_recent_count = 1\n");
    let service = workspace.start();
    let mut client = service.client();
    for name in ["one", "two"] {
        client.add_repo(&new_repo(&workspace, name)).expect("add");
    }
    let pinned = |client: &mut workpot_service::Client| -> Vec<String> {
        let repos = client.list_repos().expect("list");
        let pinned = repos.into_iter().filter(|repo| repo.pinned);
        pinned.map(|repo| repo.name).collect()
    };

    client.set_pinned("one", true).expect("pin");
    refused_with(client.set_pinned("two", true), error_code::PIN_CAP_EXCEEDED);
    assert_eq!(pinned(&mut client), ["one"]);

    client.set_pinned("one", false).expect("unpin");
    client.set_pinned("two", true).expect("pin the other");
    assert_eq!(pinned(&mut client), ["two"]);
    refused_with(client.set_pinned("absent", true), error_code::NOT_FOUND);
}

#[test]
fn alias_and_notes_are_set_and_cleared() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.client();
    client
        .add_repo(&new_repo(&workspace, "sample"))
        .expect("add");

    client.set_alias("sample", Some(" web ")).expect("alias");
    client.set_notes("web", Some("- todo\n")).expect("notes");
    let repo = client.list_repos().expect("list").remove(0);
    assert_eq!(repo.alias.as_deref(), Some("web"));
    assert_eq!(repo.notes.as_deref(), Some("- todo"));

    let too_long = client.set_alias("web", Some(&"a".repeat(65)));
    refused_with(too_long, error_code::INVALID_INPUT);
    let too_long = client.set_notes("web", Some(&"a".repeat(501)));
    refused_with(too_long, error_code::INVALID_INPUT);

    client.set_notes("web", None).expect("clear");
    client.set_alias("web", None).expect("clear");
    let repo = client.list_repos().expect("list").remove(0);
    assert_eq!((repo.alias, repo.notes), (None, None));
}

/// The clone `work` of `upstream/sample.git`, on `main`, in the catalog of a service.
fn cloned_repo(workspace: &Workspace) -> (Service, PathBuf) {
    let upstream = workspace.path("upstream");
    fs::create_dir(&upstream).expect("mkdir");
    let bare = make_bare(&upstream, "sample");
    let root = workspace.directory.path();
    git_in(root, &["clone", "-q", bare.to_str().expect("utf8"), "work"]);
    let repo = workspace.path("work").canonicalize().expect("path");
    let service = workspace.start();
    service.client().add_repo(&repo).expect("add");
    (service, repo)
}

#[test]
fn branches_are_listed_hidden_and_switched() {
    let workspace = Workspace::new();
    let (service, repo) = cloned_repo(&workspace);
    git_in(&repo, &["branch", "--no-track", "feature"]);
    let mut client = service.client();
    let listed = |client: &mut workpot_service::Client| -> Vec<(String, bool, bool)> {
        let branches = client.list_branches("work").expect("branches");
        let row = |b: workpot_core::BranchListItem| (b.name, b.checked_out, b.hidden);
        branches.into_iter().map(row).collect()
    };

    client
        .set_branch_hidden("work", "feature", true)
        .expect("hide");
    assert_eq!(
        listed(&mut client),
        [
            ("feature".to_string(), false, true),
            ("main".to_string(), true, false)
        ]
    );
    let unknown = client.set_branch_hidden("work", "feautre", true);
    refused_with(unknown, error_code::INVALID_INPUT);
    // A branch that is gone can still be taken off the hidden ones.
    git_in(&repo, &["branch", "-q", "-D", "feature"]);
    client
        .set_branch_hidden("work", "feature", false)
        .expect("show");
    git_in(&repo, &["branch", "--no-track", "feature"]);

    let folder = client.switch_branch("work", "feature").expect("switch");
    assert_eq!(folder, repo);
    assert_eq!(
        listed(&mut client),
        [
            ("feature".to_string(), true, false),
            ("main".to_string(), false, false)
        ]
    );
    let unknown = client.switch_branch("work", "absent");
    refused_with(unknown, error_code::INVALID_INPUT);

    fs::write(repo.join("file"), "1").expect("write");
    git_in(&repo, &["add", "file"]);
    let refused = refused_with(
        client.switch_branch("work", "main"),
        error_code::SWITCH_REFUSED,
    );
    assert!(refused.message.contains("uncommitted"), "{refused:?}");
}

#[test]
fn branches_are_pushed_and_pulled() {
    let workspace = Workspace::new();
    let (service, repo) = cloned_repo(&workspace);
    let mut client = service.client();
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "mine"]);

    let pushed = client.push("work", None).expect("push");
    assert_eq!((pushed.branch.as_str(), &pushed.folder), ("main", &repo));
    let mine = git_out(&repo, &["rev-parse", "HEAD"]);
    let upstream = workspace.path("upstream/sample.git");
    assert_eq!(git_out(&upstream, &["rev-parse", "main"]), mine);

    git_in(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    let pulled = client.pull("work", Some("main")).expect("pull");
    assert_eq!((pulled.branch.as_str(), &pulled.folder), ("main", &repo));
    assert_eq!(git_out(&repo, &["rev-parse", "HEAD"]), mine);

    git_in(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "other"]);
    let rejected = refused_with(client.push("work", None), error_code::GIT_FAILED);
    let printed = rejected.detail.expect("detail");
    assert!(printed.contains("[rejected]"), "{printed}");
    assert_eq!(git_out(&upstream, &["rev-parse", "main"]), mine);
    refused_with(
        client.push("work", Some("absent")),
        error_code::INVALID_INPUT,
    );
}

/// Otherwise `brnach` would push the current branch, and `name` would clear the alias.
#[test]
fn misspelled_parameters_change_nothing() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();
    for (method, params) in [
        ("repos.push", json!({"repo": "a", "brnach": "x"})),
        ("repos.pull", json!({"repo": "a", "brnach": "x"})),
        ("repos.set_alias", json!({"repo": "a", "name": "x"})),
        ("repos.set_notes", json!({"repo": "a", "note": "x"})),
        ("repos.set_pinned", json!({"repo": "a", "pin": true})),
        ("branches.set_hidden", json!({"repo": "a", "branch": "x"})),
        ("branches.switch", json!({"repo": "a", "to": "x"})),
        (
            "branches.switch",
            json!({"repo": "a", "path": "b", "branch": "x"}),
        ),
    ] {
        let request = json!({"protocol": 1, "id": 1, "method": method, "params": params});
        let answer = client.ask(&request.to_string());
        assert_eq!(answer["error"]["code"], "invalid_params", "{answer}");
    }
}

/// Otherwise a client that forgets the field would clear what the user has written.
#[test]
fn left_out_value_is_an_error_and_null_clears() {
    let workspace = Workspace::new();
    let repo = workspace.path("sample");
    git_repo(&repo);
    let service = workspace.start();
    let mut client = service.client();
    client.add_repo(&repo).expect("add");
    client.set_alias("sample", Some("web")).expect("alias");
    client.set_notes("sample", Some("call Zoe")).expect("notes");
    let mut raw = service.raw();
    let mut ask = |method: &str, params: serde_json::Value| {
        let request = json!({"protocol": 1, "id": 1, "method": method, "params": params});
        raw.ask(&request.to_string())
    };
    let mut stored = || {
        let repo = client.list_repos().expect("list").remove(0);
        (repo.alias, repo.notes)
    };

    for method in [
        "repos.set_alias",
        "repos.set_notes",
        "repos.pull",
        "repos.push",
    ] {
        let answer = ask(method, json!({"repo": "sample"}));
        assert_eq!(answer["error"]["code"], "invalid_params", "{answer}");
    }
    assert_eq!(stored(), (Some("web".into()), Some("call Zoe".into())));

    for (method, field) in [("repos.set_alias", "alias"), ("repos.set_notes", "notes")] {
        let answer = ask(method, json!({"repo": "sample", field: null}));
        assert_eq!(answer["error"], json!(null), "{answer}");
    }
    assert_eq!(stored(), (None, None));
}

#[test]
fn nullable_values_are_plain_text_or_null_on_the_wire() {
    let params = |alias: Option<&str>| SetAliasParams {
        repo: "sample".into(),
        path: None,
        alias: alias.into(),
    };
    for (alias, json) in [
        (Some("web"), json!({"repo": "sample", "alias": "web"})),
        (None, json!({"repo": "sample", "alias": null})),
    ] {
        assert_eq!(serde_json::to_value(params(alias)).expect("json"), json);
        let read: SetAliasParams = serde_json::from_value(json).expect("params");
        assert_eq!(read, params(alias));
    }
}

#[test]
fn db_reset_empties_the_catalog_and_keeps_the_configuration() {
    let workspace = Workspace::new();
    let root = workspace.path("code");
    git_repo(&root.join("sample"));
    let service = workspace.start();
    let mut client = service.client();
    client.add_root(&root).expect("add root");
    client.add_tag("sample", "work").expect("tag");

    let reset = client.reset_database().expect("reset");

    let database = workspace.path("workpot.db");
    assert_eq!(reset.database, database);
    assert_eq!(reset.deleted[0], database);
    assert_eq!(client.list_repos().expect("list"), []);
    assert_eq!(client.list_roots().expect("roots").len(), 1);
    // On disk too, and not only in the connections of the service.
    assert!(
        workspace
            .open_state()
            .list_repos()
            .expect("list")
            .is_empty()
    );

    client.sync_local().expect("sync");
    assert_eq!(client.list_tags("sample").expect("tags"), [""; 0]);
}

#[test]
fn db_reset_that_fails_can_be_repeated() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.client();
    let database = workspace.path("workpot.db");
    // A directory can be neither deleted as a file nor opened as a database.
    let block = || {
        for name in ["workpot.db-wal", "workpot.db-shm", "workpot.db"] {
            if let Err(e) = fs::remove_file(workspace.path(name)) {
                assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
            }
        }
        fs::create_dir(&database).expect("mkdir");
    };
    block();

    refused_with(client.reset_database(), error_code::INTERNAL);
    let closed = refused_with(client.list_repos(), error_code::INTERNAL);
    assert!(closed.message.contains("reset it again"), "{closed:?}");
    client.hello().expect("still serving");

    fs::remove_dir(&database).expect("unblock");
    client.reset_database().expect("second reset");
    assert_eq!(client.list_repos().expect("list"), []);
}
