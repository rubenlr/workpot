//! The scripts that `release.yml` uses to pack the binaries and to write the Homebrew tap.
//! The real tap update runs only at a release, so its logic is tested here.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const VERSION: &str = "1.2.3";
const MACOS: &str = "aarch64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";
/// The formulas of the tap, which are also the names of the two archives of a target.
const FORMULAE: [&str; 2] = ["workpot", "workpot-git"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn archive_name(formula: &str, target: &str) -> String {
    format!("{formula}-{VERSION}-{target}.tar.gz")
}

struct Release {
    dir: TempDir,
    /// The repository whose scripts run: this one, or a copy that a test changes.
    root: PathBuf,
}

impl Release {
    /// Tarballs of both targets, each with other stand-ins for the binaries, and a tap as 0.0.9
    /// left it.
    fn packed() -> Self {
        Self::packed_as(VERSION)
    }

    fn packed_as(version: &str) -> Self {
        let release = Self::new();
        release.pack(version);
        release.init_tap();
        release
    }

    /// Nothing packed yet.
    fn new() -> Self {
        Self {
            dir: TempDir::new().expect("temp dir"),
            root: repo_root(),
        }
    }

    /// With a copy of what the scripts read, so that a test can change it.
    fn with_own_repo() -> Self {
        let mut release = Self::new();
        let copy = release.path("repo");
        for folder in [
            "scripts",
            "docs/homebrew-tap-files",
            "docs/homebrew-tap-files/Formula",
            "crates/workpot-git-cli/man",
        ] {
            fs::create_dir_all(copy.join(folder)).expect("create dir");
            for entry in fs::read_dir(repo_root().join(folder)).expect("read dir") {
                let entry = entry.expect("entry");
                if entry.file_type().expect("file type").is_file() {
                    let file = Path::new(folder).join(entry.file_name());
                    fs::copy(entry.path(), copy.join(file)).expect("copy");
                }
            }
        }
        for file in ["LICENSE", "version"] {
            fs::copy(repo_root().join(file), copy.join(file)).expect("copy");
        }
        release.root = copy;
        release
    }

    /// Change one file of the copy.
    fn rewrite(&self, file: &str, change: impl Fn(&str) -> String) {
        assert_ne!(self.root, repo_root(), "only a copy may be changed");
        let path = self.root.join(file);
        let text = fs::read_to_string(&path).expect("read");
        fs::write(path, change(&text)).expect("write");
    }

    /// The git commands that a release holds, as the scripts read them.
    fn commands(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("scripts/git-commands.txt"))
            .expect("list of commands")
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    /// Stand-ins for the binaries of one target, which say what they are.
    fn build(&self, target: &str) -> PathBuf {
        let build = self.path(target);
        fs::create_dir_all(&build).expect("create build dir");
        for name in std::iter::once("workpot".to_string()).chain(self.commands()) {
            write_program(&build.join(&name), &format!("echo {name} {target}"));
        }
        build
    }

    fn package(&self, version: &str, target: &str, build: &Path) -> Output {
        self.script(
            "package-release.sh",
            &[version, target, arg(build), arg(&self.path("artifacts"))],
        )
    }

    fn pack(&self, version: &str) {
        for target in [MACOS, LINUX] {
            let build = self.build(target);
            assert_ok(&self.package(version, target, &build));
        }
    }

    fn init_tap(&self) {
        let tap = self.path("tap");
        fs::create_dir_all(tap.join("Casks")).expect("create tap");
        fs::write(tap.join("Casks/workpot.rb"), "cask \"workpot\"\n").expect("write cask");
        fs::write(tap.join("README.md"), "old\n").expect("write readme");
        self.git(&["init", "-q"]);
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", "chore: bump workpot to v0.0.9"]);
    }

    fn script_command(&self, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new("bash");
        isolated(command.arg(self.root.join("scripts").join(name)).args(args));
        command
    }

    fn script(&self, name: &str, args: &[&str]) -> Output {
        self.script_command(name, args)
            .output()
            .expect("run script")
    }

    fn check_artifacts(&self) -> Output {
        self.script(
            "check-release-artifacts.sh",
            &[VERSION, arg(&self.path("artifacts"))],
        )
    }

    fn assert_artifacts_refused(&self, reason: &str) {
        let output = self.check_artifacts();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "the check must fail: {reason}");
        assert!(stderr.contains(reason), "{reason:?} not in {stderr:?}");
    }

    /// The names in an archive, sorted.
    fn listing(&self, formula: &str, target: &str) -> Vec<String> {
        let tar = isolated(Command::new("tar").args(["-tzf", arg(&self.archive(formula, target))]))
            .output()
            .expect("run tar");
        assert_ok(&tar);
        let mut names: Vec<String> = String::from_utf8(tar.stdout)
            .expect("UTF-8")
            .lines()
            .map(str::to_string)
            .collect();
        names.sort();
        names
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
        self.script(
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

fn write_program(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write program");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("set mode");
}

/// The script of one step of `release.yml`, as the runner gets it.
fn workflow_step(name: &str) -> String {
    let release =
        fs::read_to_string(repo_root().join(".github/workflows/release.yml")).expect("release.yml");
    let (_, step) = release
        .split_once(&format!("\n      - name: {name}\n"))
        .unwrap_or_else(|| panic!("release.yml has no step {name}"));
    let step = step.split("\n      - ").next().unwrap_or(step);
    let (_, script) = step.split_once("run: |\n").expect("a script");
    script
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with("          "))
        .map(|line| format!("{}\n", line.get(10..).unwrap_or_default()))
        .collect()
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
    // Name and content as before the git commands had an archive of their own.
    for target in [MACOS, LINUX] {
        assert!(
            release
                .path("artifacts")
                .join(format!("workpot-1.2.3-{target}.tar.gz"))
                .exists()
        );
        assert_eq!(release.listing("workpot", target), ["LICENSE", "workpot"]);
    }
}

#[test]
fn packs_every_git_command_with_its_man_page() {
    let release = Release::packed();
    let commands = release.commands();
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
    assert_ok(&release.check_artifacts());
}

/// `release.yml` gives the build and the output folder relative to the checkout.
#[test]
fn packs_from_and_into_folders_that_are_given_relative() {
    let release = Release::new();
    for target in [MACOS, LINUX] {
        release.build(target);
        let output = release
            .script_command(
                "package-release.sh",
                &[VERSION, target, target, "artifacts"],
            )
            .current_dir(release.dir.path())
            .output()
            .expect("run script");
        assert_ok(&output);
    }
    assert_ok(&release.check_artifacts());
}

/// What S7 and S8 do: a name in the list is enough for the scripts.
#[test]
fn a_second_command_in_the_list_is_packed_checked_and_published() {
    let release = Release::with_own_repo();
    release.rewrite("scripts/git-commands.txt", |list| {
        format!("{list}git-second\n")
    });
    let man = release.root.join("crates/workpot-git-cli/man/git-second.1");
    fs::write(&man, ".TH GIT-SECOND 1\n").expect("write man page");
    release.pack(VERSION);
    release.init_tap();

    let names = release.listing("workpot-git", LINUX);
    for expected in [
        "bin/git-second",
        "bin/git-leftovers",
        "bin/git-base",
        "bin/git-catchup",
        "man/man1/git-base.1",
        "man/man1/git-catchup.1",
        "man/man1/git-second.1",
        "man/man1/git-leftovers.1",
    ] {
        assert!(names.iter().any(|name| name == expected), "{names:?}");
    }
    assert_ok(&release.check_artifacts());
    assert_ok(&release.update_tap(VERSION));

    for (dropped, kept) in [
        ("bin/git-second", "man/man1/git-second.1"),
        ("man/man1/git-second.1", "bin/git-second"),
    ] {
        let files: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| *name != dropped)
            .collect();
        assert!(files.contains(&kept));
        release.repack("workpot-git", LINUX, &files);
        release.assert_artifacts_refused("must contain");
    }
}

#[test]
fn packing_fails_without_a_binary_a_man_page_or_a_list() {
    for missing in ["workpot", "git-leftovers"] {
        let release = Release::new();
        let build = release.build(LINUX);
        fs::remove_file(build.join(missing)).expect("remove binary");
        let output = release.package(VERSION, LINUX, &build);
        assert!(!output.status.success(), "packed without {missing}");
    }

    let release = Release::with_own_repo();
    let build = release.build(LINUX);
    fs::remove_file(
        release
            .root
            .join("crates/workpot-git-cli/man/git-leftovers.1"),
    )
    .expect("remove man page");
    assert!(!release.package(VERSION, LINUX, &build).status.success());

    let release = Release::with_own_repo();
    release.pack(VERSION);
    release.rewrite("scripts/git-commands.txt", |_| String::new());
    for output in [
        release.package(VERSION, LINUX, &release.path(LINUX)),
        release.check_artifacts(),
    ] {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("lists no command"));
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

/// Every state that each formula can be in: missing, older, current or newer than the release.
#[test]
fn tap_update_judges_each_formula_by_itself() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Tap {
        Missing,
        Older,
        Current,
        Newer,
    }
    const STATES: [Tap; 4] = [Tap::Missing, Tap::Older, Tap::Current, Tap::Newer];
    let release = Release::packed();
    let start = release.git(&["rev-parse", "HEAD"]);
    let start = start.trim();
    assert_ok(&release.update_tap(VERSION));
    let current = release.git(&["rev-parse", "HEAD"]);
    let current = current.trim();

    for states in STATES
        .map(|first| STATES.map(|second| [first, second]))
        .concat()
    {
        // A tap with the old README and cask, and the formulas as `states` says.
        release.git(&["reset", "-q", "--hard", current]);
        release.git(&["checkout", "-q", start, "--", "README.md", "Casks"]);
        for (name, state) in FORMULAE.into_iter().zip(states) {
            let path = release.path(&format!("tap/Formula/{name}.rb"));
            let version = match state {
                Tap::Missing => {
                    fs::remove_file(path).expect("remove formula");
                    continue;
                }
                Tap::Older => "1.2.2",
                Tap::Current => continue,
                Tap::Newer => "1.3.0",
            };
            let url = format!("url \"https://example.com/releases/download/v{version}/a\"\n");
            fs::write(path, url).expect("write formula");
        }
        release.git(&["add", "-A"]);
        release.git(&["commit", "-q", "-m", "as the case says"]);
        let before = release.commits();
        let newer = states.contains(&Tap::Newer);

        assert_ok(&release.update_tap(VERSION));
        let written: Vec<&str> = FORMULAE
            .into_iter()
            .zip(states)
            .filter(|(_, state)| matches!(state, Tap::Missing | Tap::Older))
            .map(|(name, _)| name)
            .collect();
        let subject = match (written.is_empty(), newer) {
            (false, _) => Some(format!(
                "chore: bump {} to v{VERSION}",
                written.join(" and ")
            )),
            // Only the README and the cask are behind.
            (true, false) => Some(format!("chore: update the tap for v{VERSION}")),
            (true, true) => None,
        };
        assert_eq!(
            release.commits(),
            before + usize::from(subject.is_some()),
            "{states:?}"
        );
        if let Some(subject) = subject {
            assert_eq!(release.subject(), subject, "{states:?}");
        }
        assert_eq!(release.git(&["status", "--porcelain"]), "", "{states:?}");
        for (name, state) in FORMULAE.into_iter().zip(states) {
            let formula = release.git(&["show", &format!("HEAD:Formula/{name}.rb")]);
            assert_eq!(
                formula.contains("/v1.3.0/"),
                state == Tap::Newer,
                "{name} {states:?}"
            );
            assert_eq!(
                formula.contains(&release.checksum(name, LINUX)),
                state != Tap::Newer,
                "{name} {states:?}"
            );
        }
        let readme = release.git(&["show", "HEAD:README.md"]);
        assert_eq!(readme == "old\n", newer, "{states:?}");
        assert_eq!(
            release.path("tap/Casks/workpot.rb").exists(),
            newer,
            "{states:?}"
        );

        let head = release.git(&["rev-parse", "HEAD"]);
        assert_ok(&release.update_tap(VERSION));
        assert_eq!(release.git(&["rev-parse", "HEAD"]), head, "{states:?}");
    }
}

/// A prerelease comes before its release, also when only one formula has that.
#[test]
fn tap_update_for_a_prerelease_leaves_a_final_formula_alone() {
    let release = Release::packed_as("1.2.3-rc1");
    release.published("workpot", "1.2.3");
    release.published("workpot-git", "1.2.3-rc1");

    assert_ok(&release.update_tap("1.2.3-rc1"));
    assert_eq!(release.subject(), "chore: bump workpot-git to v1.2.3-rc1");
    assert!(
        release
            .git(&["show", "HEAD:Formula/workpot.rb"])
            .contains("/v1.2.3/")
    );
    assert_eq!(release.git(&["show", "HEAD:README.md"]), "old\n");
}

/// Nothing is written before both formulas are complete.
#[test]
fn tap_update_leaves_the_tap_untouched_when_a_formula_cannot_be_written() {
    let placeholder = format!("@SHA256:{LINUX}@");
    for formula in FORMULAE {
        let template = format!("docs/homebrew-tap-files/Formula/{formula}.rb");
        for (from, to, reason) in [
            (placeholder.as_str(), "none", "has no @SHA256:"),
            (
                "license \"Unlicense\"",
                "license \"@LICENSE@\"",
                "placeholders left",
            ),
        ] {
            let release = Release::with_own_repo();
            release.pack(VERSION);
            release.init_tap();
            release.rewrite(&template, |text| {
                assert!(text.contains(from), "{from} not in {template}");
                text.replace(from, to)
            });
            release.assert_tap_refuses(reason);
        }
    }
}

/// The release before the git commands had four files. That is not a release any more.
#[test]
fn artifacts_of_one_archive_only_are_refused() {
    for name in FORMULAE {
        let release = Release::new();
        release.pack(VERSION);
        for target in [MACOS, LINUX] {
            fs::remove_file(release.archive(name, target)).expect("remove archive");
            fs::remove_file(release.checksum_file(name, target)).expect("remove checksum");
        }
        release.assert_artifacts_refused("but found");
    }
}

#[test]
fn artifacts_with_wrong_content_are_refused() {
    let release = Release::new();
    let git: Vec<String> = std::iter::once("LICENSE".to_string())
        .chain(
            release
                .commands()
                .into_iter()
                .flat_map(|name| [format!("bin/{name}"), format!("man/man1/{name}.1")]),
        )
        .collect();
    let cli = ["LICENSE".to_string(), "workpot".to_string()];
    for (formula, complete) in [("workpot", &cli[..]), ("workpot-git", &git[..])] {
        let complete: Vec<&str> = complete.iter().map(String::as_str).collect();
        // Without any one of its files, and with one too many.
        let mut wrong: Vec<Vec<&str>> = (0..complete.len())
            .map(|dropped| {
                let mut files = complete.clone();
                files.remove(dropped);
                files
            })
            .collect();
        wrong.push([&complete[..], &["bin/workpot"]].concat());
        for files in wrong {
            let release = Release::new();
            release.pack(VERSION);
            assert_ok(&release.check_artifacts());
            release.repack(formula, LINUX, &files);
            release.assert_artifacts_refused("must contain");
        }
    }
}

#[test]
fn artifacts_with_a_wrong_checksum_file_are_refused() {
    let release = Release::new();
    release.pack(VERSION);
    let file = release.checksum_file("workpot-git", LINUX);
    let good = fs::read_to_string(&file).expect("read checksum");

    for (text, reason) in [
        // The other archive of the same target, with its own checksum.
        (
            fs::read_to_string(release.checksum_file("workpot", LINUX)).expect("read checksum"),
            "is the checksum of workpot-1.2.3-",
        ),
        (
            good.replace("workpot-git-", "other-"),
            "is the checksum of other-",
        ),
        (format!("{good}{good}"), "is not a single SHA-256 line"),
        (String::new(), "is not a single SHA-256 line"),
        (
            format!(
                "{}  {}\n",
                "0".repeat(64),
                archive_name("workpot-git", LINUX)
            ),
            "does not match its checksum",
        ),
    ] {
        fs::write(&file, text).expect("write checksum");
        release.assert_artifacts_refused(reason);
    }
    fs::write(&file, good).expect("write checksum");
    assert_ok(&release.check_artifacts());
}

/// The smoke build and a release run this before they pack; a command has its own name.
#[test]
fn release_yml_runs_every_binary_and_wants_the_version_from_it() {
    let script = workflow_step("Run the binaries");
    let run = |workpot: &str, command: &str| {
        let release = Release::with_own_repo();
        let version = fs::read_to_string(release.root.join("version")).expect("version");
        let version = version.trim();
        let build = release.root.join("target").join(LINUX).join("release");
        fs::create_dir_all(&build).expect("create dir");
        let program = |name: &str, says: &str| {
            write_program(&build.join(name), &format!("echo \"{says} {version}\""));
        };
        program("workpot", workpot);
        // Every command of the list, so that a new name does not fail this test.
        for name in release.commands() {
            program(&name, &name.replacen("git-", "git ", 1));
        }
        program("git-leftovers", command);
        isolated(Command::new("bash").args(["-c", &script]))
            .env("TARGET", LINUX)
            .current_dir(&release.root)
            .output()
            .expect("run the step")
    };
    assert_ok(&run("workpot", "git leftovers"));
    assert!(!run("other", "git leftovers").status.success());
    assert!(!run("workpot", "git-leftovers").status.success());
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

    let output = release
        .script_command(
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
