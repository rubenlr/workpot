//! The scripts that `release.yml` uses to pack the binary and to write the Homebrew tap.
//! The real tap update runs only at a release, so its logic is tested here.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const VERSION: &str = "1.2.3";
const MACOS: &str = "aarch64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";

struct Release {
    dir: TempDir,
}

impl Release {
    /// Tarballs of both targets, each with another stand-in for the binary, and a tap as 0.0.9
    /// left it.
    fn packed() -> Self {
        Self::packed_as(VERSION)
    }

    fn packed_as(version: &str) -> Self {
        let release = Self {
            dir: TempDir::new().expect("temp dir"),
        };
        for target in [MACOS, LINUX] {
            let binary = release.path(target);
            fs::write(&binary, format!("#!/bin/sh\necho {target}\n")).expect("write binary");
            assert_ok(&script(
                "package-release.sh",
                &[
                    version,
                    target,
                    arg(&binary),
                    arg(&release.path("artifacts")),
                ],
            ));
        }
        let tap = release.path("tap");
        fs::create_dir_all(tap.join("Casks")).expect("create tap");
        fs::write(tap.join("Casks/workpot.rb"), "cask \"workpot\"\n").expect("write cask");
        fs::write(tap.join("README.md"), "old\n").expect("write readme");
        release.git(&["init", "-q"]);
        release.git(&["add", "."]);
        release.git(&["commit", "-q", "-m", "chore: bump workpot to v0.0.9"]);
        release
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn archive(&self, target: &str) -> PathBuf {
        self.path(&format!("artifacts/workpot-{VERSION}-{target}.tar.gz"))
    }

    fn checksum_file(&self, target: &str) -> PathBuf {
        self.path(&format!(
            "artifacts/workpot-{VERSION}-{target}.tar.gz.sha256"
        ))
    }

    fn checksum(&self, target: &str) -> String {
        let line = fs::read_to_string(self.checksum_file(target)).expect("read checksum");
        line.split(' ').next().expect("checksum").to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = with_git_identity(Command::new("git").args(args))
            .current_dir(self.path("tap"))
            .output()
            .expect("run git");
        assert_ok(&output);
        String::from_utf8(output.stdout).expect("UTF-8")
    }

    fn update_tap(&self, version: &str) -> Output {
        script(
            "update-homebrew-tap.sh",
            &[
                version,
                arg(&self.path("artifacts")),
                arg(&self.path("tap")),
            ],
        )
    }

    fn assert_tap_refuses(&self, reason: &str) {
        let output = self.update_tap(VERSION);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "the update must fail: {reason}");
        assert!(stderr.contains(reason), "{reason:?} not in {stderr:?}");
        assert_eq!(self.git(&["rev-list", "--count", "HEAD"]).trim(), "1");
        assert_eq!(self.git(&["status", "--porcelain"]), "");
    }
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

fn with_git_identity(command: &mut Command) -> &mut Command {
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
}

fn script(name: &str, args: &[&str]) -> Output {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name);
    with_git_identity(Command::new("bash").arg(path).args(args))
        .output()
        .expect("run script")
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn packs_an_executable_and_the_license() {
    let release = Release::packed();
    let unpacked = release.path("unpacked");
    fs::create_dir(&unpacked).expect("create dir");
    let tar = Command::new("tar")
        .args(["-xzf", arg(&release.archive(LINUX)), "-C", arg(&unpacked)])
        .output()
        .expect("run tar");
    assert_ok(&tar);

    let run = Command::new(unpacked.join("workpot"))
        .output()
        .expect("run the unpacked binary");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), LINUX);
    assert!(unpacked.join("LICENSE").exists());
}

#[test]
fn tap_update_replaces_the_cask_with_a_complete_formula_in_one_commit() {
    let release = Release::packed();
    assert_ok(&release.update_tap(VERSION));

    let formula = release.git(&["show", "HEAD:Formula/workpot.rb"]);
    assert!(!formula.contains("@VERSION@") && !formula.contains("@SHA256"));
    assert_ne!(release.checksum(MACOS), release.checksum(LINUX));
    for target in [MACOS, LINUX] {
        // The checksum on the line after the URL is the one of the same target.
        let expected = format!(
            "/releases/download/v{VERSION}/workpot-{VERSION}-{target}.tar.gz\"\nsha256 \"{}\"\n",
            release.checksum(target)
        );
        let unindented: String = formula.lines().map(|l| format!("{}\n", l.trim())).collect();
        assert!(
            unindented.contains(&expected),
            "{expected} not in {formula}"
        );
    }

    assert_eq!(release.git(&["rev-list", "--count", "HEAD"]).trim(), "2");
    assert_eq!(
        release.git(&["log", "-1", "--format=%s"]).trim(),
        "chore: bump workpot to v1.2.3"
    );
    assert_eq!(
        release.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "Formula/workpot.rb\nREADME.md\n"
    );
    assert!(
        release
            .git(&["show", "HEAD:README.md"])
            .contains("brew services start workpot")
    );
}

#[test]
fn a_second_tap_update_for_the_same_release_succeeds_without_a_commit() {
    let release = Release::packed();
    assert_ok(&release.update_tap(VERSION));
    let head = release.git(&["rev-parse", "HEAD"]);

    assert_ok(&release.update_tap(VERSION));
    assert_eq!(release.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(release.git(&["status", "--porcelain"]), "");
}

#[test]
fn tap_update_for_an_older_release_leaves_the_tap_alone() {
    // (version in the tap, version of the release, whether it replaces the one in the tap)
    for (current, version, replaced) in [
        ("1.2.2", "1.2.3", true),
        ("1.2.3-rc1", "1.2.3", true),
        ("1.2.4", "1.2.3", false),
        ("1.10.0", "1.2.3", false),
        ("1.2.2", "1.2.3-rc1", true),
        ("1.2.3", "1.2.3-rc1", false),
    ] {
        let release = Release::packed_as(version);
        let formula = release.path("tap/Formula/workpot.rb");
        fs::create_dir(release.path("tap/Formula")).expect("create dir");
        fs::write(
            &formula,
            format!("url \"https://example.com/releases/download/v{current}/workpot.tar.gz\"\n"),
        )
        .expect("write formula");
        release.git(&["add", "."]);
        release.git(&["commit", "-q", "-m", "current"]);

        assert_ok(&release.update_tap(version));
        let commits = release.git(&["rev-list", "--count", "HEAD"]);
        assert_eq!(
            commits.trim() == "3",
            replaced,
            "{version} on a tap at {current}"
        );
        assert_eq!(release.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn tap_update_refuses_the_checksum_file_of_the_other_target() {
    let release = Release::packed();
    fs::copy(release.checksum_file(LINUX), release.checksum_file(MACOS)).expect("copy checksum");
    release.assert_tap_refuses("is the checksum of workpot-1.2.3-x86_64-unknown-linux-gnu.tar.gz");
}

#[test]
fn tap_update_refuses_an_archive_that_does_not_match_its_checksum() {
    let release = Release::packed();
    fs::copy(release.archive(LINUX), release.archive(MACOS)).expect("copy archive");
    release.assert_tap_refuses("does not match its checksum");
}

#[test]
fn tap_update_refuses_an_archive_without_the_binary() {
    let release = Release::packed();
    let artifacts = release.path("artifacts");
    let name = format!("workpot-{VERSION}-{LINUX}.tar.gz");
    let repack = format!(
        "cp '{}' LICENSE && tar -czf '{name}' LICENSE && rm LICENSE && shasum -a 256 '{name}' > '{name}.sha256'",
        arg(&release.path(LINUX))
    );
    let output = Command::new("bash")
        .args(["-ec", &repack])
        .current_dir(artifacts)
        .output()
        .expect("repack");
    assert_ok(&output);
    release.assert_tap_refuses("must contain LICENSE and workpot only");
}

#[test]
fn tap_update_refuses_missing_and_additional_files() {
    let release = Release::packed();
    let extra = release.path("artifacts/workpot-1.2.3-aarch64.dmg");
    fs::write(&extra, "").expect("write file");
    release.assert_tap_refuses("but found");

    fs::remove_file(extra).expect("remove file");
    fs::remove_file(release.archive(LINUX)).expect("remove archive");
    release.assert_tap_refuses("but found");
}

#[test]
fn tap_update_refuses_a_version_that_is_not_one() {
    let release = Release::packed();
    for version in ["v1.2.3", "1.2", "1.2.3/x", "1.2.3\"; system(\"id\"); \""] {
        let output = release.update_tap(version);
        assert!(!output.status.success(), "{version} must be refused");
        assert!(String::from_utf8_lossy(&output.stderr).contains("not a version"));
    }
}
