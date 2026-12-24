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
    let resolve = |identifier: &str| resolve_repo_identifier(&env.ctx, identifier).ok();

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
        resolve_repo_identifier(&env.ctx, identifier).expect_err("must not resolve")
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
