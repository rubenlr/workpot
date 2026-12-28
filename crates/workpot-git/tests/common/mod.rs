//! A clone of a bare remote in a temporary folder, away from the config of the user and the system.
//! The tests of the commands use it too.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

/// What a hook or the shell of the user can set, and what would point a test at another repo.
pub const REPO_ENV: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG_PARAMETERS",
];

pub fn environment(home: &Path) -> Vec<(&'static str, String)> {
    let home = home.display().to_string();
    vec![
        ("HOME", home.clone()),
        ("XDG_CONFIG_HOME", home),
        ("GIT_CONFIG_GLOBAL", "/dev/null".to_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".to_string()),
        ("GIT_AUTHOR_NAME", "Test".to_string()),
        ("GIT_AUTHOR_EMAIL", "test@example.com".to_string()),
        ("GIT_COMMITTER_NAME", "Test".to_string()),
        ("GIT_COMMITTER_EMAIL", "test@example.com".to_string()),
    ]
}

pub fn isolate(command: &mut Command, home: &Path) {
    for name in REPO_ENV {
        command.env_remove(name);
    }
    command.envs(environment(home));
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub remote: PathBuf,
    pub work: PathBuf,
}

impl Fixture {
    /// The content that `commit` of `folder` brought: the files it added or changed.
    #[allow(dead_code)]
    pub fn introduced(&self, folder: &std::path::Path, commit: &str) -> Vec<String> {
        let args = [
            "diff-tree",
            "-r",
            "--root",
            "--no-commit-id",
            "--no-renames",
        ];
        self.git_in(folder, &[&args[..], &[commit]].concat())
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace().skip(2);
                let (old, new) = (fields.next()?, fields.next()?);
                (old != new && new.bytes().any(|byte| byte != b'0')).then(|| new.to_string())
            })
            .collect()
    }

    /// The content of all files that `rev` of `folder` has.
    #[allow(dead_code)]
    pub fn contents(&self, folder: &std::path::Path, rev: &str) -> Vec<String> {
        self.git_in(folder, &["ls-tree", "-r", "--format=%(objectname)", rev])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// `main` with one commit, pushed, and `origin/HEAD` set by the clone.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let remote = dir.path().join("remote.git");
        let work = dir.path().join("work");
        let fixture = Self { dir, remote, work };
        let root = fixture.dir.path().to_path_buf();
        fixture.git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        fixture.git_in(&root, &["init", "-q", "-b", "main", "seed"]);
        let seed = root.join("seed");
        fixture.git_in(&seed, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        fixture.git_in(&seed, &["push", "-q", "../remote.git", "main"]);
        fixture.git_in(&root, &["clone", "-q", "remote.git", "work"]);
        fixture
    }

    pub fn git_in(&self, folder: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        isolate(&mut command, self.dir.path());
        let output = command
            .arg("-C")
            .arg(folder)
            .args(args)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.work, args)
    }

    pub fn commit(&self, file: &str) {
        std::fs::write(self.work.join(file), file).expect("write");
        self.git(&["add", "--", file]);
        self.git(&["commit", "-q", "-m", file]);
    }

    /// A branch from `main` with one commit; `main` is checked out afterwards.
    pub fn branch_with_commit(&self, name: &str) {
        self.git(&["switch", "-q", "-c", name, "main"]);
        self.commit(&name.replace('/', "-"));
        self.git(&["switch", "-q", "main"]);
    }

    /// Merge with a merge commit into `main`, and push that.
    pub fn land(&self, name: &str) {
        self.git(&["merge", "-q", "--no-ff", "-m", "land", name]);
        self.git(&["push", "-q", "origin", "main"]);
    }

    /// The host deletes a branch; the clone has not heard of it yet.
    pub fn delete_on_remote(&self, name: &str) {
        self.git_in(&self.remote, &["branch", "-q", "-D", name]);
    }
}

/// The library runs git with the environment of this process, so it is set too.
pub fn fixture() -> Fixture {
    static ISOLATE: Once = Once::new();
    ISOLATE.call_once(|| {
        let home = tempfile::tempdir().expect("tempdir").keep();
        // SAFETY: every test starts here, so no other test reads the environment meanwhile.
        unsafe {
            for name in REPO_ENV {
                std::env::remove_var(name);
            }
            for (name, value) in environment(&home) {
                std::env::set_var(name, value);
            }
        }
    });
    Fixture::new()
}
