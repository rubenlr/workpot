//! Distribution — repo invariants: tarballs of the CLI and of the git commands for two targets, a
//! Homebrew formula with a service for the one and a formula for the other. Guards against the
//! return of the desktop app, the cask, `workpot update`, DMG artifacts or install.sh.

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workpot repo root")
}

fn read_repo_file(rel: &str) -> String {
    fs::read_to_string(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn assert_path_missing(rel: &str) {
    let path = repo_root().join(rel);
    assert!(
        !path.exists(),
        "expected {rel} to be absent, found {}",
        path.display()
    );
}

#[test]
fn help_does_not_list_update_subcommand() {
    Command::cargo_bin("workpot")
        .expect("workpot binary")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Commands:"))
        .stdout(predicate::str::contains("  open "))
        .stdout(predicate::str::contains("\n  update\n").not());
}

#[test]
fn help_lists_all_subcommand_descriptions() {
    Command::cargo_bin("workpot")
        .expect("workpot binary")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("  repo      "))
        .stdout(predicate::str::contains("Register"))
        .stdout(predicate::str::contains("  roots     "))
        .stdout(predicate::str::contains("watch root"))
        .stdout(predicate::str::contains("  excludes  "))
        .stdout(predicate::str::contains("exclude"));
}

#[test]
fn update_subcommand_is_unrecognized() {
    Command::cargo_bin("workpot")
        .expect("workpot binary")
        .args(["update"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

#[test]
fn cli_dependencies_exclude_update_crates() {
    let manifest = read_repo_file("crates/workpot-cli/Cargo.toml");
    let deps_section = manifest
        .split("[dev-dependencies]")
        .next()
        .expect("[dependencies] section");
    for forbidden in ["reqwest", "sha2", "serde_json"] {
        assert!(
            !deps_section.contains(&format!("{forbidden} =")),
            "workpot-cli [dependencies] must not include {forbidden}"
        );
    }
}

/// Cargo alone can build everything that ships: `workpot` and the git commands.
#[test]
fn workspace_is_the_five_crates_of_the_binaries() {
    let manifest = read_repo_file("Cargo.toml");
    let members = manifest
        .lines()
        .find_map(|line| line.strip_prefix("members = "));
    assert_eq!(
        members,
        Some(
            r#"["crates/workpot-git", "crates/workpot-git-cli", "crates/workpot-core", "crates/workpot-service", "crates/workpot-cli"]"#
        )
    );
    assert_path_missing("package.json");
}

#[test]
fn install_md_is_homebrew_only() {
    let install = read_repo_file("INSTALL.md");
    assert!(install.contains("brew install rubenlr/workpot/workpot"));
    assert!(install.contains("brew services start workpot"));
    assert!(install.contains("brew upgrade workpot"));
    assert!(install.contains("brew services restart workpot"));
    assert!(install.contains("brew install rubenlr/workpot/workpot-git"));
    assert!(install.contains("brew upgrade workpot-git"));
    assert!(install.contains("brew uninstall workpot-git"));
    assert!(!install.contains("install.sh"));
    assert!(!install.contains("workpot update"));
    assert!(
        !install.to_ascii_lowercase().contains("dmg"),
        "INSTALL.md must not document DMG install"
    );
}

/// `brew upgrade` does not replace a cask by a formula, and `--zap` would delete the catalog.
#[test]
fn install_md_explains_the_switch_from_the_cask() {
    let install = read_repo_file("INSTALL.md");
    assert!(install.contains("brew uninstall --cask workpot"));
    assert!(install.contains("--zap"));
    assert!(!install.contains("--cask --zap") && !install.contains("--zap --cask"));
}

/// The version that `check-release-binary.sh` enforces is the one that users read about.
#[test]
fn install_md_names_the_glibc_version_that_the_release_checks() {
    let script = read_repo_file("scripts/check-release-binary.sh");
    let version = script
        .lines()
        .find_map(|line| line.strip_prefix("MAX_GLIBC="))
        .expect("MAX_GLIBC");
    assert!(read_repo_file("INSTALL.md").contains(&format!("glibc {version}")));
}

#[test]
fn distribution_strategy_records_all_decisions() {
    let doc = read_repo_file("docs/distribution-strategy.md");
    for n in 1..=25 {
        assert!(
            doc.contains(&format!("D-{n:02}")),
            "docs/distribution-strategy.md missing D-{n:02}"
        );
    }
}

#[test]
fn homebrew_formula_installs_the_cli_and_runs_the_service() {
    let formula = read_repo_file("docs/homebrew-tap-files/Formula/workpot.rb");
    for line in [
        "class Workpot < Formula",
        "bin.install \"workpot\"",
        "run [opt_bin/\"workpot\", \"serve\"]",
        "keep_alive true",
        "environment_variables PATH: std_service_path_env",
        "log_path var/\"log/workpot.log\"",
        "error_log_path var/\"log/workpot.log\"",
        "depends_on arch: :arm64",
        "depends_on arch: :x86_64",
        "sha256 \"@SHA256:aarch64-apple-darwin@\"",
        "sha256 \"@SHA256:x86_64-unknown-linux-gnu@\"",
    ] {
        assert!(
            formula.lines().any(|l| l.trim() == line),
            "formula lacks {line}"
        );
    }
    // Its users get the same archives as before the git commands had a formula.
    for target in ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"] {
        let url = format!(
            "url \"https://github.com/rubenlr/workpot/releases/download/v@VERSION@/workpot-@VERSION@-{target}.tar.gz\""
        );
        assert!(
            formula.lines().any(|l| l.trim() == url),
            "formula lacks {url}"
        );
    }
    assert!(!formula.contains("workpot-git"));
}

/// Others install the git commands without Workpot. A new command is not named in the formula.
#[test]
fn homebrew_formula_of_the_git_commands_needs_nothing_of_workpot() {
    let formula = read_repo_file("docs/homebrew-tap-files/Formula/workpot-git.rb");
    for line in [
        "class WorkpotGit < Formula",
        "uses_from_macos \"git\", since: :sonoma",
        "depends_on arch: :arm64",
        "depends_on arch: :x86_64",
        "sha256 \"@SHA256:aarch64-apple-darwin@\"",
        "sha256 \"@SHA256:x86_64-unknown-linux-gnu@\"",
        "bin.install Dir[\"bin/*\"]",
        "man1.install Dir[\"man/man1/*\"]",
        // `brew test` runs every command that was installed and looks for its man page.
        "commands = bin.glob(\"git-*\")",
        "refute_empty commands",
        "assert_equal \"#{name.tr(\"-\", \" \")} #{version}\", shell_output(\"#{command} --version\").strip",
        "assert_path_exists man1/\"#{name}.1\"",
    ] {
        assert!(
            formula.lines().any(|l| l.trim() == line),
            "formula lacks {line}"
        );
    }
    assert!(!formula.contains("depends_on \"workpot"));
    for command in read_repo_file("scripts/git-commands.txt").split_whitespace() {
        assert!(!formula.contains(command), "{command} belongs in the list");
    }
}

#[test]
fn homebrew_cask_is_gone() {
    assert_path_missing("docs/homebrew-tap-files/Casks");
}

#[test]
fn legacy_install_scripts_removed() {
    assert_path_missing("scripts/install.sh");
    assert_path_missing("scripts/tests/install_smoke.sh");
    assert_path_missing("crates/workpot-cli/src/update.rs");
    assert_path_missing("crates/workpot-cli/tests/update_smoke.rs");
}

fn workflow_text(name: &str) -> String {
    read_repo_file(&format!(".github/workflows/{name}"))
}

#[test]
fn release_workflows_build_no_dmg_and_sign_nothing() {
    for file in ["release.yml", "tagpr.yml"] {
        let text = workflow_text(file);
        assert!(!text.contains("dmg:"), "{file} must not define a dmg job");
        assert!(
            !text.contains("APPLE_CERTIFICATE"),
            "{file} must not reference Apple signing secrets"
        );
    }
}

#[test]
fn release_yml_builds_both_targets_and_no_app_bundle() {
    let release = workflow_text("release.yml");
    for target in ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"] {
        assert!(release.contains(&format!("- target: {target}\n")));
    }
    for script in [
        "check-release-binary.sh",
        "package-release.sh",
        "check-release-artifacts.sh",
        "update-homebrew-tap.sh",
    ] {
        assert!(release.contains(&format!("bash scripts/{script} ")));
    }
    for gone in ["npm", "Workpot.app", "Casks"] {
        assert!(!release.contains(gone), "release.yml still has {gone}");
    }
    assert_path_missing(".github/workflows/release-smoke.yml");
}

/// The text of one job in `release.yml`.
fn release_job(name: &str) -> String {
    let release = workflow_text("release.yml");
    let (_, rest) = release
        .split_once(&format!("\n  {name}:\n"))
        .unwrap_or_else(|| panic!("release.yml has no job {name}"));
    rest.lines()
        .take_while(|line| line.is_empty() || line.starts_with("   ") || line.starts_with("  #"))
        .map(|line| format!("{line}\n"))
        .collect()
}

/// A smoke build must not be able to publish, and only the jobs that publish see a secret.
#[test]
fn release_yml_publishes_only_outside_a_dry_run() {
    for job in ["ensure-master", "github-release", "tap-update"] {
        assert!(
            release_job(job).contains("\n    if: needs.prepare.outputs.dry_run == 'false'\n"),
            "{job} must not run in a dry run"
        );
    }
    for job in ["prepare", "build", "check"] {
        let text = release_job(job);
        assert!(!text.contains("secrets."), "{job} must not use a secret");
        assert!(!text.contains("contents: write"), "{job} must not write");
    }
    // Nothing is uploaded unchecked, and nothing reaches the tap that is not uploaded.
    assert!(release_job("github-release").contains("\n    needs: [prepare, check]\n"));
    assert!(
        release_job("tap-update")
            .contains("\n    needs: [prepare, ensure-master, github-release]\n")
    );
    assert!(workflow_text("release.yml").contains("\npermissions:\n  contents: read\n"));
    assert!(release_job("tap-update").contains("secrets.HOMEBREW_TAP_TOKEN"));
    assert!(!release_job("github-release").contains("HOMEBREW_TAP_TOKEN"));
}

/// Every job builds the commit that was found on master, not whatever the tag names by then.
#[test]
fn release_yml_checks_out_the_verified_commit() {
    let verified = "needs.ensure-master.outputs.sha }}";
    let or_dispatched = "ref: ${{ needs.prepare.outputs.dry_run == 'true' && github.sha || ";
    for (job, expected) in [
        ("build", format!("{or_dispatched}{verified}")),
        ("check", format!("{or_dispatched}{verified}")),
        ("tap-update", format!("ref: ${{{{ {verified}")),
    ] {
        let text = release_job(job);
        let refs: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("ref:"))
            .collect();
        assert_eq!(refs, [expected.as_str()], "{job}");
        // Without it the ref would be empty, and checkout would take the head of a branch.
        assert!(
            text.lines()
                .any(|line| line.starts_with("    needs: [") && line.contains("ensure-master")),
            "{job} must need ensure-master"
        );
    }
    let source = release_job("ensure-master");
    assert!(source.contains("\n      sha: ${{ steps.tag.outputs.sha }}\n"));
    assert!(source.contains("\n        id: tag\n"));
    assert!(source.contains("echo \"sha=${tag_sha}\" >> \"$GITHUB_OUTPUT\""));
}

/// The tap script skips a version older than the one in the tap, which a smoke version always is.
#[test]
fn release_yml_rehearses_the_tap_update_without_the_published_formula() {
    let check = release_job("check");
    let (_, rehearsal) = check.split_once("git clone").expect("clone of the tap");
    let (before_update, _) = rehearsal
        .split_once("update-homebrew-tap.sh")
        .expect("rehearsal");
    assert!(before_update.contains("rm -f \"$tap\"/Formula/*.rb"));
}

/// Inputs reach a script through `env`, never as text inside it.
#[test]
fn release_yml_scripts_contain_no_expressions() {
    let release = workflow_text("release.yml");
    let mut script_indent = None;
    for line in release.lines().filter(|line| !line.trim().is_empty()) {
        let indent = line.len() - line.trim_start().len();
        if script_indent.is_some_and(|start| indent <= start) {
            script_indent = None;
        }
        let key = line.trim_start().trim_start_matches("- ");
        if key.starts_with("run:") {
            script_indent = Some(indent);
        }
        assert!(
            script_indent.is_none() || !line.contains("${{"),
            "expression in a script: {line}"
        );
    }
}

/// macOS runners are often unavailable, so nothing that runs on a pull request may need one.
#[test]
fn pull_request_workflows_use_no_macos_runner() {
    assert!(!workflow_text("ci.yml").contains("macos-"));
    assert!(!workflow_text("release.yml").contains("pull_request:"));
}

/// A tag made with GITHUB_TOKEN starts no workflow, so `tagpr.yml` has to call `release.yml`.
#[test]
fn tagpr_yml_calls_the_release_workflow_for_a_new_tag() {
    let text = workflow_text("tagpr.yml");
    assert!(text.contains("uses: ./.github/workflows/release.yml"));
    assert!(text.contains("tag: ${{ needs.tagpr.outputs.tag }}"));
    assert_path_missing(".github/workflows/release-artifacts.yml");
}

/// With GITHUB_TOKEN the release pull request would get no CI, and its merge would tag nothing.
#[test]
fn tagpr_yml_merges_the_release_pull_request_with_the_release_token() {
    let text = workflow_text("tagpr.yml");
    assert!(text.contains("GITHUB_TOKEN: ${{ secrets.RELEASE_TOKEN }}"));
    assert!(text.contains("GH_TOKEN: ${{ secrets.RELEASE_TOKEN }}"));
    assert!(text.contains("gh pr merge \"$PR\" --repo \"$GITHUB_REPOSITORY\" --squash --auto\n"));
}

/// Cargo reads the version from `Cargo.toml`, and the release takes its tag from `version`.
#[test]
fn version_file_and_cargo_agree() {
    assert_eq!(read_repo_file("version").trim(), env!("CARGO_PKG_VERSION"));
}

/// tagpr changes the first match in each file of `.tagpr` and nothing else.
#[test]
fn crates_do_not_repeat_the_workspace_version() {
    assert!(read_repo_file(".tagpr").contains("versionFile = version,Cargo.toml\n"));
    for name in [
        "workpot-git",
        "workpot-git-cli",
        "workpot-core",
        "workpot-service",
        "workpot-cli",
    ] {
        let manifest = read_repo_file(&format!("crates/{name}/Cargo.toml"));
        assert!(
            manifest.contains("\nversion.workspace = true\n"),
            "{name} must inherit the version"
        );
        for line in manifest.lines().filter(|l| l.contains("path = \"../")) {
            assert!(!line.contains("version"), "{name}: {line}");
        }
    }
}

/// Others are to use the library without Workpot. Cargo alone would allow a dev-dependency on it.
#[test]
fn workpot_git_stands_alone_and_is_not_published() {
    let manifest = read_repo_file("crates/workpot-git/Cargo.toml");
    assert!(manifest.contains("\npublish.workspace = true\n"));
    assert!(manifest.contains("\n[lints]\nworkspace = true\n"));
    assert!(!manifest.contains("path ="), "depends on a local crate");
    assert!(read_repo_file("Cargo.toml").contains("\npublish = false\n"));
}

/// The words of an array such as `TARGETS=(a b)` in a script.
fn array_of(script: &str, name: &str) -> Vec<String> {
    read_repo_file(&format!("scripts/{script}"))
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=("))?.strip_suffix(')'))
        .unwrap_or_else(|| panic!("{script} has no {name}"))
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// The archives of a target are the formulas of the tap. Every place that counts or matches the
/// published files follows from them and from the targets.
#[test]
fn release_workflows_know_every_archive_of_every_target() {
    let targets = array_of("check-release-artifacts.sh", "TARGETS");
    let archives = array_of("check-release-artifacts.sh", "ARCHIVES");
    assert_eq!(archives, ["workpot", "workpot-git"]);
    assert_eq!(archives, array_of("update-homebrew-tap.sh", "FORMULAE"));

    let built: Vec<String> = release_job("build")
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- target: "))
        .map(str::to_string)
        .collect();
    assert_eq!(built, targets);

    // A pattern starts with the name and the version, so it matches one archive only.
    let patterns: String = archives
        .iter()
        .map(|name| format!("--pattern \"{name}-${{VERSION}}-*\" "))
        .collect();
    let download = release_job("tap-update");
    assert!(download.contains(&format!("{patterns}--dir artifacts")));
    assert_eq!(download.matches("--pattern ").count(), archives.len());

    // The smoke build shows and parses the formula of each.
    let rehearsal = format!("for name in {}; do", archives.join(" "));
    assert!(release_job("check").contains(&rehearsal));

    // Each archive has a checksum file.
    let files = targets.len() * archives.len() * 2;
    assert!(workflow_text("tagpr.yml").contains(&format!("\n          EXPECTED: {files} #")));
}

/// The binaries of both archives come from the one checkout of the job, and each is checked.
#[test]
fn release_yml_builds_and_checks_the_git_commands_like_the_cli() {
    let build = release_job("build");
    assert_eq!(build.matches("actions/checkout@").count(), 1);
    for line in [
        "cargo build --release --locked -p workpot-cli --target \"$TARGET\"",
        "cargo build --release --locked -p workpot-git-cli --target \"$TARGET\"",
        "bash scripts/check-release-binary.sh \"target/$TARGET/release/$binary\"",
        "printed=\"$(\"target/$TARGET/release/$binary\" --version)\"",
        "bash scripts/package-release.sh \"$VERSION\" \"$TARGET\" \"target/$TARGET/release\" dist",
    ] {
        assert!(build.contains(line), "build lacks {line}");
    }
    // The checks and the run cover `workpot` and every command of the list.
    assert_eq!(
        build
            .matches("commands=\"$(cat scripts/git-commands.txt)\"")
            .count(),
        2
    );
    assert_eq!(
        build.matches("for binary in workpot $commands; do").count(),
        2
    );
}

#[test]
fn releasing_md_documents_the_tarballs_without_legacy_artifacts() {
    let doc = read_repo_file("docs/releasing.md");
    for target in ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"] {
        assert!(doc.contains(&format!("`workpot-X.Y.Z-{target}.tar.gz`")));
        assert!(doc.contains(&format!("`workpot-X.Y.Z-{target}.tar.gz.sha256`")));
        assert!(doc.contains(&format!("`workpot-git-X.Y.Z-{target}.tar.gz`")));
        assert!(doc.contains(&format!("`workpot-git-X.Y.Z-{target}.tar.gz.sha256`")));
    }
    assert!(doc.contains("v0.0.0-smoke"));
    assert!(doc.contains("dry_run"));
    for gone in ["Workpot.app", "install.sh", "workpot update"] {
        assert!(!doc.contains(gone), "releasing.md still has {gone}");
    }
    assert!(!doc.to_ascii_lowercase().contains("dmg"));
}
