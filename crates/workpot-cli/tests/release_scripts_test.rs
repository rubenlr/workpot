//! The scripts that `release.yml` uses to pack the binaries and to write the Homebrew tap.
//! The real tap update runs only at a release, so its logic is tested here.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const VERSION: &str = "1.2.3";
const MACOS: &str = "aarch64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";
/// The formulas of the tap, which are also the names of the two archives of a target.
const FORMULAE: [&str; 2] = ["workpot", "workpot-git"];

/// The git commands that a release holds, as the scripts read them.
fn git_commands() -> Vec<&'static str> {
    include_str!("../../../scripts/git-commands.txt")
        .lines()
        .collect()
}

fn archive_name(formula: &str, target: &str) -> String {
    format!("{formula}-{VERSION}-{target}.tar.gz")
}

struct Release {
    dir: TempDir,
}

impl Release {
    /// Tarballs of both targets, each with other stand-ins for the binaries, and a tap as 0.0.9
    /// left it.
    fn packed() -> Self {
        Self::packed_as(VERSION)
    }

    fn packed_as(version: &str) -> Self {
        let release = Self {
            dir: TempDir::new().expect("temp dir"),
        };
        for target in [MACOS, LINUX] {
            let build = release.path(target);
            fs::create_dir(&build).expect("create build dir");
            for name in ["workpot"].into_iter().chain(git_commands()) {
                fs::write(
                    build.join(name),
                    format!("#!/bin/sh\necho {name} {target}\n"),
                )
                .expect("write binary");
            }
            assert_ok(&script(
                "package-release.sh",
                &[
                    version,
                    target,
                    arg(&build),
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

    fn archive(&self, formula: &str, target: &str) -> PathBuf {
        self.path("artifacts").join(archive_name(formula, target))
    }

    fn checksum_file(&self, formula: &str, target: &str) -> PathBuf {
        self.path("artifacts")
            .join(format!("{}.sha256", archive_name(formula, target)))
    }

    fn checksum(&self, formula: &str, target: &str) -> String {
        let line = fs::read_to_string(self.checksum_file(formula, target)).expect("read checksum");
        line.split(' ').next().expect("checksum").to_string()
    }

    fn unpack(&self, formula: &str, target: &str) -> PathBuf {
        let unpacked = self.path(&format!("unpacked-{formula}-{target}"));
        fs::create_dir(&unpacked).expect("create dir");
        let tar = isolated(Command::new("tar").args([
            "-xzf",
            arg(&self.archive(formula, target)),
            "-C",
            arg(&unpacked),
        ]))
        .output()
        .expect("run tar");
        assert_ok(&tar);
        unpacked
    }

    /// A formula in the tap that was written for `version`.
    fn published(&self, formula: &str, version: &str) {
        fs::create_dir_all(self.path("tap/Formula")).expect("create dir");
        fs::write(
            self.path(&format!("tap/Formula/{formula}.rb")),
            format!("url \"https://example.com/releases/download/v{version}/{formula}.tar.gz\"\n"),
        )
        .expect("write formula");
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", "current"]);
    }

    fn commits(&self) -> usize {
        let count = self.git(&["rev-list", "--count", "HEAD"]);
        count.trim().parse().expect("number of commits")
    }

    fn subject(&self) -> String {
        self.git(&["log", "-1", "--format=%s"]).trim().to_string()
    }

    /// Replace an archive by one that holds `files`, with a checksum that matches.
    fn repack(&self, formula: &str, target: &str, files: &[&str]) {
        let staging = self.path("repack");
        for file in files {
            let file = staging.join(file);
            fs::create_dir_all(file.parent().expect("parent")).expect("create dir");
            fs::write(file, "").expect("write file");
        }
        let name = archive_name(formula, target);
        let repack = format!(
            "tar -C '{}' -czf '{name}' {} && shasum -a 256 '{name}' > '{name}.sha256'",
            arg(&staging),
            files.join(" ")
        );
        let output = isolated(Command::new("bash").args(["-ec", &repack]))
            .current_dir(self.path("artifacts"))
            .output()
            .expect("repack");
        assert_ok(&output);
    }

    fn git(&self, args: &[&str]) -> String {
        let output = isolated(Command::new("git").args(args))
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
        assert_eq!(self.commits(), 1);
        assert_eq!(self.git(&["status", "--porcelain"]), "");
    }
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

/// Without the variables that a git hook or `git rebase -x` sets: with `GIT_DIR` or
/// `GIT_INDEX_FILE`, the git calls here would work on this checkout instead of the temporary tap.
fn isolated(command: &mut Command) -> &mut Command {
    let local = Command::new("git")
        .args(["rev-parse", "--local-env-vars"])
        .output()
        .expect("list the local variables of git");
    for name in String::from_utf8(local.stdout).expect("UTF-8").lines() {
        command.env_remove(name);
    }
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
}

fn script_command(name: &str, args: &[&str]) -> Command {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name);
    let mut command = Command::new("bash");
    isolated(command.arg(path).args(args));
    command
}

fn script(name: &str, args: &[&str]) -> Output {
    script_command(name, args).output().expect("run script")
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
fn packs_the_cli_with_the_license() {
    let release = Release::packed();
    let unpacked = release.unpack("workpot", LINUX);

    let run = Command::new(unpacked.join("workpot"))
        .output()
        .expect("run the unpacked binary");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        format!("workpot {LINUX}")
    );
    assert!(unpacked.join("LICENSE").exists());
    assert!(!unpacked.join("bin").exists());
}

#[test]
fn packs_every_git_command_with_its_man_page() {
    let release = Release::packed();
    let commands = git_commands();
    assert!(!commands.is_empty());
    for target in [MACOS, LINUX] {
        let unpacked = release.unpack("workpot-git", target);
        for name in &commands {
            let run = Command::new(unpacked.join("bin").join(name))
                .output()
                .expect("run the unpacked binary");
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).trim(),
                format!("{name} {target}")
            );
            let man = format!("man/man1/{name}.1");
            assert_eq!(
                fs::read(unpacked.join(&man)).expect("man page in the archive"),
                fs::read(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../workpot-git-cli/man/{name}.1"))
                )
                .expect("man page of the repository")
            );
        }
        assert!(unpacked.join("LICENSE").exists());
        // Homebrew would install it next to the commands.
        assert!(!unpacked.join("bin/workpot").exists());
    }
}

#[test]
fn tap_update_replaces_the_cask_with_complete_formulas_in_one_commit() {
    let release = Release::packed();
    assert_ok(&release.update_tap(VERSION));

    for name in FORMULAE {
        let formula = release.git(&["show", &format!("HEAD:Formula/{name}.rb")]);
        assert!(!formula.contains("@VERSION@") && !formula.contains("@SHA256"));
        assert_ne!(release.checksum(name, MACOS), release.checksum(name, LINUX));
        for target in [MACOS, LINUX] {
            // The checksum on the line after the URL is the one of the same archive.
            let expected = format!(
                "/releases/download/v{VERSION}/{name}-{VERSION}-{target}.tar.gz\"\nsha256 \"{}\"\n",
                release.checksum(name, target)
            );
            let unindented: String = formula.lines().map(|l| format!("{}\n", l.trim())).collect();
            assert!(
                unindented.contains(&expected),
                "{expected} not in {formula}"
            );
        }
    }

    assert_eq!(release.commits(), 2);
    assert_eq!(
        release.subject(),
        "chore: bump workpot and workpot-git to v1.2.3"
    );
    assert_eq!(
        release.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "Formula/workpot-git.rb\nFormula/workpot.rb\nREADME.md\n"
    );
    let readme = release.git(&["show", "HEAD:README.md"]);
    assert!(readme.contains("brew services start workpot"));
    assert!(readme.contains("brew install rubenlr/workpot/workpot-git"));
}

/// The first release with the git commands finds only the formula `workpot` in the tap.
#[test]
fn tap_update_adds_a_formula_that_the_tap_lacks() {
    let release = Release::packed();
    release.published("workpot", VERSION);

    assert_ok(&release.update_tap(VERSION));
    for name in FORMULAE {
        let formula = release.git(&["show", &format!("HEAD:Formula/{name}.rb")]);
        assert!(formula.contains(&release.checksum(name, LINUX)), "{name}");
    }
    assert_eq!(release.commits(), 3);
}

#[test]
fn tap_update_brings_only_the_formula_that_is_out_of_date() {
    for stale in FORMULAE {
        let release = Release::packed();
        assert_ok(&release.update_tap(VERSION));
        release.published(stale, "1.2.2");

        assert_ok(&release.update_tap(VERSION));
        assert_eq!(release.subject(), format!("chore: bump {stale} to v1.2.3"));
        assert_eq!(
            release.git(&["diff", "--name-only", "HEAD~1"]),
            format!("Formula/{stale}.rb\n")
        );
        assert_eq!(release.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn tap_update_keeps_a_newer_formula_and_still_writes_the_other() {
    for newer in FORMULAE {
        let release = Release::packed();
        release.published(newer, "1.3.0");
        let published = release.git(&["show", &format!("HEAD:Formula/{newer}.rb")]);

        assert_ok(&release.update_tap(VERSION));
        assert_eq!(
            release.git(&["show", &format!("HEAD:Formula/{newer}.rb")]),
            published
        );
        let other = FORMULAE
            .into_iter()
            .find(|name| *name != newer)
            .expect("two");
        assert_eq!(release.subject(), format!("chore: bump {other} to v1.2.3"));
        // The README and the cask belong to the newer release.
        assert_eq!(release.git(&["show", "HEAD:README.md"]), "old\n");
        assert!(release.path("tap/Casks/workpot.rb").exists());
        assert_eq!(release.git(&["status", "--porcelain"]), "");
    }
}

/// As from a git hook: the script must work on the tap that it was given, and on nothing else.
#[test]
fn tap_update_ignores_the_git_variables_of_the_caller() {
    let release = Release::packed();
    let other = release.path("other");
    fs::create_dir(&other).expect("create dir");
    let init = isolated(Command::new("git").args(["init", "-q"]))
        .current_dir(&other)
        .output()
        .expect("run git");
    assert_ok(&init);

    let output = script_command(
        "update-homebrew-tap.sh",
        &[
            VERSION,
            arg(&release.path("artifacts")),
            arg(&release.path("tap")),
        ],
    )
    .env("GIT_DIR", other.join(".git"))
    .env("GIT_WORK_TREE", &other)
    .env("GIT_INDEX_FILE", other.join(".git/index"))
    .output()
    .expect("run script");

    assert_ok(&output);
    assert_eq!(release.commits(), 2);
    assert_eq!(release.git(&["status", "--porcelain"]), "");
    assert!(!other.join(".git/index").exists());
    assert!(!other.join("Formula").exists());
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
        for formula in FORMULAE {
            release.published(formula, current);
        }
        let before = release.commits();

        assert_ok(&release.update_tap(version));
        assert_eq!(
            release.commits() == before + 1,
            replaced,
            "{version} on a tap at {current}"
        );
        assert_eq!(release.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn tap_update_refuses_the_checksum_file_of_the_other_archive() {
    for (of, to, reason) in [
        (
            ("workpot", LINUX),
            ("workpot", MACOS),
            "is the checksum of workpot-1.2.3-x86_64-unknown-linux-gnu.tar.gz",
        ),
        (
            ("workpot", MACOS),
            ("workpot-git", MACOS),
            "is the checksum of workpot-1.2.3-aarch64-apple-darwin.tar.gz",
        ),
    ] {
        let release = Release::packed();
        fs::copy(
            release.checksum_file(of.0, of.1),
            release.checksum_file(to.0, to.1),
        )
        .expect("copy checksum");
        release.assert_tap_refuses(reason);
    }
}

#[test]
fn tap_update_refuses_an_archive_that_does_not_match_its_checksum() {
    let release = Release::packed();
    fs::copy(
        release.archive("workpot", LINUX),
        release.archive("workpot-git", LINUX),
    )
    .expect("copy archive");
    release.assert_tap_refuses("does not match its checksum");
}

#[test]
fn tap_update_refuses_an_archive_without_the_binary() {
    let release = Release::packed();
    release.repack("workpot", LINUX, &["LICENSE"]);
    release.assert_tap_refuses("must contain LICENSE workpot and nothing else");
}

#[test]
fn tap_update_refuses_a_git_archive_without_a_man_page_or_with_more() {
    let expected = "must contain LICENSE bin/git-";
    let complete: Vec<String> = std::iter::once("LICENSE".to_string())
        .chain(
            git_commands()
                .into_iter()
                .flat_map(|name| [format!("bin/{name}"), format!("man/man1/{name}.1")]),
        )
        .collect();
    let complete: Vec<&str> = complete.iter().map(String::as_str).collect();

    // The last one is a man page.
    let release = Release::packed();
    release.repack("workpot-git", MACOS, &complete[..complete.len() - 1]);
    release.assert_tap_refuses(expected);

    let release = Release::packed();
    release.repack(
        "workpot-git",
        MACOS,
        &[&complete[..], &["bin/workpot"]].concat(),
    );
    release.assert_tap_refuses(expected);
}

#[test]
fn tap_update_refuses_missing_and_additional_files() {
    let release = Release::packed();
    let extra = release.path("artifacts/workpot-1.2.3-aarch64.dmg");
    fs::write(&extra, "").expect("write file");
    release.assert_tap_refuses("but found");
    fs::remove_file(extra).expect("remove file");

    // One archive of the two is not a release.
    for name in FORMULAE {
        let release = Release::packed();
        fs::remove_file(release.archive(name, LINUX)).expect("remove archive");
        fs::remove_file(release.checksum_file(name, LINUX)).expect("remove checksum");
        release.assert_tap_refuses("but found");
    }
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
