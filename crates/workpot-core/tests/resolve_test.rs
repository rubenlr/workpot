#![allow(clippy::disallowed_methods)]

mod common;

use common::{clone_env, git_cmd};
use std::path::{Path, PathBuf};
use workpot_core::{ResolveError, resolve_repo_identifier};

fn git_repo(path: &Path) -> PathBuf {
    let status = git_cmd()
        .args(["init", "-q"])
        .arg(path)
        .status()
        .expect("git init");
    assert!(status.success());
    path.canonicalize().expect("canonical path")
}

/// Each repo carries the name of the next rule, so that a wrong order finds the wrong repo.
#[test]
fn path_wins_over_alias_alias_over_name_and_name_over_remote() {
    let env = clone_env(&["api", "web"]);
    let first = git_repo(&env.dir.path().join("first"));
    let second = git_repo(&env.dir.path().join("second"));
    let api = git_repo(&env.dir.path().join("api"));
    for path in [&first, &second, &api] {
        env.ctx.register_manual(path).expect("register");
    }
    let key = |path: &Path| path.display().to_string();
    env.ctx
        .set_alias(&key(&first), Some("second"))
        .expect("alias");
    let resolve = |identifier: &str| resolve_repo_identifier(&env.ctx, identifier, None).ok();

    assert_eq!(resolve(&key(&second)), Some(key(&second)), "exact path");
    let detour = format!("{}/../second", first.display());
    assert_eq!(resolve(&detour), Some(key(&second)), "canonical path");
    assert_eq!(resolve("second"), Some(key(&first)), "alias before name");
    assert_eq!(resolve(" api "), Some(key(&api)), "name before remote");
    assert_eq!(
        resolve("web"),
        Some(key(&env.clone_root.join("web"))),
        "planned clone path of a remote repo"
    );
}

#[test]
fn relative_path_wins_over_names_only_when_it_leads_to_a_repo_of_the_catalog() {
    let env = clone_env(&["api"]);
    let registered = git_repo(&env.dir.path().join("registered"));
    let named = git_repo(&env.dir.path().join("named"));
    let other = git_repo(&env.dir.path().join("other"));
    for path in [&registered, &named] {
        env.ctx.register_manual(path).expect("register");
    }
    let key = |path: &Path| path.display().to_string();
    env.ctx
        .set_alias(&key(&named), Some("group/repo"))
        .expect("alias");
    let resolve = |identifier: &str, path: Option<&Path>| {
        resolve_repo_identifier(&env.ctx, identifier, path).ok()
    };

    let detour = other.join("../registered");
    assert_eq!(resolve("group/repo", Some(&detour)), Some(key(&registered)));
    for elsewhere in [&other, &env.dir.path().join("missing")] {
        assert_eq!(resolve("group/repo", Some(elsewhere)), Some(key(&named)));
    }

    let here = std::env::current_dir().expect("working directory");
    let up = "../".repeat(here.components().count() - 1);
    let relative = format!("{up}{}", key(&registered).trim_start_matches('/'));
    assert!(Path::new(&relative).exists());
    assert_eq!(resolve(&relative, None), None, "whose working directory?");
}

/// `workpot open` asks twice: with what the user typed and then with the path that it got.
#[test]
fn path_that_ends_with_a_space_leads_back_to_its_own_repo() {
    let env = clone_env(&[]);
    let plain = git_repo(&env.dir.path().join("repo"));
    let spaced = git_repo(&env.dir.path().join("repo "));
    for path in [&plain, &spaced] {
        env.ctx.register_manual(path).expect("register");
        let key = path.display().to_string();
        let resolved = resolve_repo_identifier(&env.ctx, &key, None).expect("repo");
        assert_eq!(resolved, key);
    }
}

#[test]
fn failures_have_the_messages_that_the_cli_shows() {
    let env = clone_env(&["api"]);
    let one = git_repo(&env.dir.path().join("one"));
    let two = git_repo(&env.dir.path().join("two"));
    for path in [&one, &two] {
        env.ctx.register_manual(path).expect("register");
        env.ctx
            .set_alias(&path.display().to_string(), Some("same"))
            .expect("alias");
    }
    let fail = |identifier: &str| {
        resolve_repo_identifier(&env.ctx, identifier, None).expect_err("must not resolve")
    };

    assert_eq!(fail("absent").to_string(), "repo not found: absent");
    assert_eq!(fail("  ").to_string(), "repo not found: (empty identifier)");
    let ambiguous = fail("same");
    assert!(matches!(ambiguous, ResolveError::Ambiguous(_)));
    assert_eq!(
        ambiguous.to_string(),
        format!(
            "error: ambiguous repo alias 'same'; matches:\n1. {}\n2. {}\n\
             use the full path from 'workpot list'",
            one.display(),
            two.display()
        )
    );
}
