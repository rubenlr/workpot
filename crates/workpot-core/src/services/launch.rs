use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::AppState;
use crate::domain::config::ClonePolicy;

/// Location of the bundled CLI inside an `Applications` directory.
#[cfg(target_os = "macos")]
const CURSOR_BUNDLED_CLI: &str = "Applications/Cursor.app/Contents/Resources/app/bin/cursor";

/// macOS Cursor.app bundled CLI locations (bare `cursor` is often missing from GUI PATH).
#[cfg(target_os = "macos")]
fn cursor_bundled_candidates() -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/").join(CURSOR_BUNDLED_CLI)];
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(CURSOR_BUNDLED_CLI));
    }
    paths
}

/// Resolve bare `cursor` to an installed Cursor.app binary on macOS; honor absolute paths and other programs.
fn resolve_launch_program(program: &str) -> String {
    if program != "cursor" {
        return program.to_string();
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in cursor_bundled_candidates() {
            if candidate.is_file() {
                return candidate.display().to_string();
            }
        }
    }
    program.to_string()
}

/// Split `launch_cmd` template into program + args after substituting `{path}`.
fn build_command(template: &str, repo_path: &Path) -> Result<(String, Vec<String>), String> {
    crate::services::path_cmd_template::build_path_cmd_template(template, repo_path, "launch_cmd")
}

/// A repo that is on disk and can be opened in the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTarget {
    /// Catalog path of the repo, for [`AppState::touch_last_opened_at`].
    pub path: PathBuf,
    /// Folder to open. Differs from `path` for a bare repo, which opens in one of its worktrees.
    pub folder: PathBuf,
    /// The configured `launch_cmd`, with its `{path}` placeholder.
    pub launch_cmd: String,
}

/// Everything `workpot open` needs before it starts the editor. Clones the repo first when it is
/// only indexed and its source policy allows that.
pub fn prepare_open(ctx: &AppState, path: &str) -> Result<OpenTarget, String> {
    let catalog_path = ensure_cloned_for_open(ctx, path)?.unwrap_or_else(|| PathBuf::from(path));
    let folder = ctx
        .catalog_launch_path(&catalog_path)
        .map_err(|e| e.to_string())?;
    let launch_cmd = ctx.config().map_err(|e| e.to_string())?.launch_cmd.clone();
    Ok(OpenTarget {
        path: catalog_path,
        folder,
        launch_cmd,
    })
}

/// Start the editor, with the environment and the working directory of this process.
pub fn start_editor(target: &OpenTarget) -> Result<(), String> {
    let (program, args) = build_command(&target.launch_cmd, &target.folder)?;
    let program = resolve_launch_program(&program);
    let mut child = Command::new(&program)
        .args(&args)
        .spawn()
        .map_err(|e| format!("failed to launch {program}: {e}"))?;
    std::thread::spawn(move || {
        if let Err(e) = child.wait() {
            log::warn!("waiting for the launched IDE process failed: {e}");
        }
    });
    Ok(())
}

/// Launch an indexed repo via configured `launch_cmd` and record `last_opened_at` on success.
pub fn launch_repo(ctx: &AppState, path: &str) -> Result<(), String> {
    let target = prepare_open(ctx, path)?;
    start_editor(&target)?;
    ctx.touch_last_opened_at(&target.path)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// When `path` is an indexed-but-not-cloned remote repo, clone it first if its source policy
/// allows (`on_open` / `auto`). Returns the catalog path of the fresh clone, or `None` when
/// `path` is not a remote-only entry.
pub fn ensure_cloned_for_open(
    ctx: &AppState,
    path: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(record) = ctx
        .remote_only_record(Path::new(path))
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let policy = ctx
        .config()
        .map_err(|e| e.to_string())?
        .remote(&record.source_id)
        .map(|s| s.clone_policy)
        .ok_or_else(|| {
            format!(
                "remote source {:?} is no longer configured",
                record.source_id
            )
        })?;
    if policy == ClonePolicy::Manual {
        return Err(format!(
            "{} is not cloned; clone it first (`workpot clone {}`)",
            record.full_path, record.full_path
        ));
    }
    let outcome = ctx.clone_remote(path).map_err(|e| e.to_string())?;
    Ok(Some(outcome.local_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppState;
    use std::fs;

    #[test]
    fn build_command_cursor_template() {
        let (program, args) =
            build_command("cursor --new-window {path}", Path::new("/tmp/foo")).expect("parse");
        assert_eq!(program, "cursor");
        assert!(args.contains(&"--new-window".to_string()));
        assert!(args.iter().any(|a| a == "/tmp/foo"));
    }

    #[test]
    fn build_command_rejects_unbalanced_quotes() {
        let err = build_command("cursor \"unclosed {path}", Path::new("/tmp/foo"))
            .expect_err("unbalanced");
        assert!(err.contains("invalid launch_cmd"));
    }

    #[test]
    fn build_command_rejects_template_without_path_placeholder() {
        let err = build_command("cursor --new-window", Path::new("/tmp/foo"))
            .expect_err("missing placeholder");
        assert!(err.contains("{path}"));
    }

    #[test]
    fn build_command_handles_spaces_in_repo_path() {
        let (program, args) =
            build_command("cursor --new-window {path}", Path::new("/tmp/my repos/foo"))
                .expect("parse");
        assert_eq!(program, "cursor");
        assert!(args.iter().any(|a| a == "/tmp/my repos/foo"));
    }

    #[test]
    fn build_command_rejects_newline_in_repo_path() {
        let err = build_command("cursor --new-window {path}", Path::new("/tmp/foo\nbar"))
            .expect_err("newline");
        assert!(err.contains("newline"));
    }

    #[test]
    fn resolve_launch_program_leaves_absolute_path_unchanged() {
        let abs = "/Applications/Cursor.app/Contents/Resources/app/bin/cursor";
        assert_eq!(resolve_launch_program(abs), abs);
        assert_eq!(resolve_launch_program("/opt/cursor"), "/opt/cursor");
    }

    #[test]
    fn resolve_launch_program_leaves_non_cursor_unchanged() {
        assert_eq!(resolve_launch_program("code"), "code");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_launch_program_finds_bundled_cursor_when_installed() {
        let system = PathBuf::from("/Applications/Cursor.app/Contents/Resources/app/bin/cursor");
        let user = std::env::var_os("HOME").map(|home| {
            PathBuf::from(home).join("Applications/Cursor.app/Contents/Resources/app/bin/cursor")
        });
        let expected = [Some(system), user]
            .into_iter()
            .flatten()
            .find(|path| path.is_file())
            .map_or_else(|| "cursor".to_string(), |path| path.display().to_string());
        assert_eq!(resolve_launch_program("cursor"), expected);
    }

    #[test]
    fn launch_repo_rejects_unindexed_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        let db_path = dir.path().join("workpot.db");
        let ctx = AppState::open_with_paths(config_path, db_path).expect("open");
        let err = launch_repo(&ctx, "/tmp/not-in-index").expect_err("not indexed");
        assert!(
            err.to_lowercase().contains("not found"),
            "expected not found, got: {err}"
        );
    }

    #[test]
    fn launch_repo_updates_last_opened_at() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        let db_path = dir.path().join("workpot.db");
        fs::write(
            &config_path,
            r#"
watch_roots = []
excludes = []
launch_cmd = "/usr/bin/true {path}"
"#,
        )
        .expect("write config");
        let ctx = AppState::open_with_paths(config_path, db_path).expect("open");
        let repo_path = dir.path().join("sample");
        fs::create_dir_all(&repo_path).expect("mkdir");
        crate::testing::git_cmd()
            .args(["init"])
            .current_dir(&repo_path)
            .output()
            .expect("git init");
        ctx.register_manual(&repo_path).expect("register");
        launch_repo(&ctx, &repo_path.display().to_string()).expect("launch");
        let repos = ctx.list_repos().expect("list");
        assert!(
            repos[0].last_opened_at.is_some(),
            "last_opened_at should be set after launch"
        );
    }
}
