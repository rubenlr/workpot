//! Random histories from a fixed seed: the user works, somebody else pushes, replaces and removes
//! commits, or deletes the branch and creates it again, and `catchup --push` runs in between.
//! After each run nothing may be lost, nothing that was removed may come back, and the dry run
//! before it must have told what it did.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{Outcome, Plan, Push, Pushed, Request, Runner, Session, Skip, execute};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

const HISTORIES: u64 = 12;
const STEPS: u64 = 20;
const THREADS: u64 = 6;
const PROTECTED: [&str; 2] = ["main", "release/1"];

/// A xorshift generator: the same histories on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

struct History {
    fixture: Fixture,
    other: PathBuf,
    random: Random,
    commits: u32,
    /// What somebody else took off `feat` on the remote.
    removed: BTreeSet<String>,
    /// The user took the remote version with `reset --hard`, and nothing was pushed since.
    took: bool,
    log: Vec<String>,
    /// How often each kind of end was seen.
    seen: BTreeMap<&'static str, u32>,
}

impl History {
    fn new(seed: u64) -> Self {
        let fixture = fixture();
        fixture.git(&["push", "-q", "origin", "main:release/1"]);
        fixture.git(&["switch", "-q", "-c", "topic", "main"]);
        fixture.commit("topic");
        fixture.git(&["switch", "-q", "-c", "feat", "main"]);
        fixture.commit("mine");
        fixture.git(&["push", "-q", "-u", "origin", "feat"]);
        let root = fixture.dir.path().to_path_buf();
        fixture.git_in(&root, &["clone", "-q", "remote.git", "other"]);
        let exclude = fixture.work.join(".git/info/exclude");
        fs::write(exclude, "*.ign\n").expect("exclude");
        Self {
            other: root.join("other"),
            fixture,
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            commits: 0,
            removed: BTreeSet::new(),
            took: false,
            log: Vec::new(),
            seen: BTreeMap::new(),
        }
    }

    fn git(&mut self, args: &[&str]) -> String {
        self.log.push(args.join(" "));
        self.fixture.git(args)
    }

    fn theirs(&mut self, args: &[&str]) -> String {
        self.log.push(format!("other: {}", args.join(" ")));
        self.fixture.git_in(&self.other, args)
    }

    /// A file of its own, or now and then one of two that both sides change.
    fn file(&mut self) -> String {
        self.commits += 1;
        if self.random.below(2) == 0 {
            format!("s{}", self.random.below(2))
        } else {
            format!("f{}", self.commits)
        }
    }

    fn commit(&mut self) {
        let file = self.file();
        fs::write(self.fixture.work.join(&file), self.commits.to_string()).expect("write");
        // A file of that name can be untracked here.
        self.git(&["add", "-f", "--", &file]);
        self.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("c{}", self.commits),
        ]);
    }

    fn untracked_names(&self) -> Vec<String> {
        ["u0", "u1", "k0.ign", "k1.ign"]
            .map(str::to_string)
            .into_iter()
            .filter(|name| self.fixture.work.join(name).exists())
            .filter(|name| {
                self.fixture
                    .git(&["ls-files", "--", name.as_str()])
                    .is_empty()
            })
            .collect()
    }

    fn their_commit(&mut self, branch: &str) {
        let at = format!("origin/{branch}");
        self.theirs(&["fetch", "-q", "--prune"]);
        self.theirs(&["switch", "-q", "-C", branch, &at]);
        // Now and then a file at a path that the user has for themselves.
        let own = self.untracked_names();
        let file = match own.first() {
            Some(name) if self.random.below(3) == 0 => name.clone(),
            _ => self.file(),
        };
        fs::write(self.other.join(&file), format!("theirs {}", self.commits)).expect("write");
        self.theirs(&["add", "-f", "--", &file]);
        let message = format!("t{}", self.commits);
        self.theirs(&["commit", "-q", "--allow-empty", "-m", &message]);
        self.theirs(&["push", "-q", "origin", branch]);
    }

    /// Somebody else removes or replaces the last commit of `feat` on the remote.
    fn take_off(&mut self, replace: bool) {
        self.theirs(&["fetch", "-q", "--prune"]);
        self.theirs(&["switch", "-q", "-C", "feat", "origin/feat"]);
        let own = self.theirs(&["rev-list", "--count", "HEAD", "--not", "origin/main"]);
        if own == "0" {
            return;
        }
        let before = self.reachable(&self.fixture.remote, "feat");
        if replace {
            self.commits += 1;
            let message = format!("again {}", self.commits);
            self.theirs(&["commit", "-q", "--allow-empty", "--amend", "-m", &message]);
        } else {
            self.theirs(&["reset", "-q", "--hard", "HEAD^"]);
        }
        self.theirs(&["push", "-q", "--force", "origin", "feat"]);
        let after = self.reachable(&self.fixture.remote, "feat");
        self.removed.extend(before.difference(&after).cloned());
    }

    /// Somebody else deletes `feat` and pushes it again without its last commit, and other
    /// fetches than those of `catchup` see both.
    fn delete_and_create_again(&mut self) {
        self.theirs(&["fetch", "-q", "--prune"]);
        let own = self.theirs(&["rev-list", "--count", "origin/feat", "--not", "origin/main"]);
        if own == "0" {
            return;
        }
        let before = self.reachable(&self.fixture.remote, "feat");
        let kept = self.theirs(&["rev-parse", "origin/feat^"]);
        self.theirs(&["push", "-q", "origin", ":feat"]);
        self.git(&["fetch", "-q", "--prune"]);
        let again = format!("{kept}:refs/heads/feat");
        self.theirs(&["push", "-q", "origin", &again]);
        self.git(&["fetch", "-q"]);
        let after = self.reachable(&self.fixture.remote, "feat");
        self.removed.extend(before.difference(&after).cloned());
    }

    fn reachable(&self, folder: &std::path::Path, name: &str) -> BTreeSet<String> {
        self.fixture
            .git_in(folder, &["rev-list", name])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The user drops their own version for the one of the remote, and works on.
    fn take_theirs(&mut self) {
        self.git(&["fetch", "-q"]);
        self.attempt(&["reset", "-q", "--hard", "origin/feat"]);
        self.took = true;
        self.commit();
        if self.random.below(2) == 0 {
            self.catch_up();
        }
    }

    /// The user makes one commit of all they have on top of the remote version.
    fn commit_again(&mut self) {
        self.git(&["fetch", "-q"]);
        self.attempt(&["reset", "-q", "--soft", "origin/feat"]);
        self.commits += 1;
        let message = format!("again {}", self.commits);
        self.git(&["commit", "-q", "--allow-empty", "-m", &message]);
        if self.random.below(2) == 0 {
            self.catch_up();
        }
    }

    /// Content that was taken off `feat`, and that no branch of `remote` has, is not in what a run
    /// added to `feat`.
    fn check_content(&self, remote: &BTreeMap<String, String>, on_remote: &BTreeSet<String>) {
        let folder = &self.fixture.remote;
        let gone: BTreeSet<String> = self
            .removed
            .iter()
            .flat_map(|commit| self.fixture.introduced(folder, commit))
            .collect();
        let there: BTreeSet<String> = remote
            .values()
            .flat_map(|tip| self.fixture.contents(folder, tip))
            .collect();
        let mut had = BTreeSet::new();
        for tip in remote.values() {
            had.extend(self.reachable(folder, tip));
        }
        for commit in on_remote.difference(&had) {
            let back: Vec<String> = self
                .fixture
                .introduced(folder, commit)
                .into_iter()
                .filter(|blob| gone.contains(blob) && !there.contains(blob))
                .collect();
            self.check(
                back.is_empty(),
                &format!("removed content is back: {back:?}"),
            );
        }
    }

    fn step(&mut self) {
        match self.random.below(100) {
            0..16 => self.commit(),
            16..28 => self.their_commit("feat"),
            28..38 => self.their_commit("main"),
            38..41 => self.their_commit("release/1"),
            41..45 => self.take_off(false),
            45..47 => self.take_off(true),
            47..52 => self.delete_and_create_again(),
            52..55 => {
                self.commits += 1;
                let message = format!("amended {}", self.commits);
                self.git(&["commit", "-q", "--allow-empty", "--amend", "-m", &message]);
            }
            55..58 => {
                if self.git(&["rev-list", "--count", "HEAD", "--not", "origin/main"]) != "0" {
                    self.attempt(&["reset", "-q", "--keep", "HEAD^"]);
                }
            }
            58..62 => {
                self.git(&["switch", "-q", "topic"]);
                self.commit();
                self.git(&["switch", "-q", "feat"]);
            }
            62..64 => self.merge("topic"),
            64..65 => self.merge("release/1"),
            65..74 => {
                let name = ["u0", "u1", "k0.ign", "k1.ign"]
                    [usize::try_from(self.random.below(4)).expect("index")];
                if !self.fixture.work.join(name).exists() {
                    fs::write(self.fixture.work.join(name), "for myself").expect("write");
                    self.log.push(format!("write {name}"));
                }
            }
            74..79 => self.take_theirs(),
            79..83 => self.commit_again(),
            _ => self.catch_up(),
        }
    }

    /// Git of the user that may refuse, as for a conflict or a file in the way.
    fn attempt(&mut self, args: &[&str]) {
        let mut command = std::process::Command::new("git");
        common::isolate(&mut command, self.fixture.dir.path());
        let output = command
            .arg("-C")
            .arg(&self.fixture.work)
            .args(args)
            .output()
            .expect("git");
        self.log
            .push(format!("{}: {}", args.join(" "), output.status.success()));
    }

    /// A merge of the user, which is taken back when it does not go through.
    fn merge(&mut self, name: &str) {
        self.attempt(&["merge", "-q", "--no-edit", "--no-overwrite-ignore", name]);
        if self.fixture.work.join(".git/MERGE_HEAD").exists() {
            self.git(&["merge", "--abort"]);
        }
    }

    fn plan(&self) -> (Repo, Plan) {
        let repo = Repo::discover(&self.fixture.work).expect("repo");
        let session = Session::start(&repo).expect("start");
        let patience = Patience {
            limit: Duration::from_secs(60),
            wanted: &|| true,
        };
        let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
        let branches = Branches::read(&repo, &[]).expect("branches");
        let request = Request {
            push: true,
            fetched: true,
            unfetched: &unfetched,
        };
        let plan = session.plan(&repo, &branches, &request).expect("plan");
        (repo, plan)
    }

    fn catch_up(&mut self) {
        let hook = self.fixture.work.join(".git/hooks/pre-merge-commit");
        let failing = self.random.below(4) == 0;
        if failing {
            fs::create_dir_all(hook.parent().expect("folder")).expect("hooks");
            fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        // Now and then with a change that is not committed.
        let changed = self.fixture.work.join("mine");
        let kept = fs::read_to_string(&changed).ok();
        let dirty = kept.is_some()
            && !self.fixture.git(&["ls-files", "--", "mine"]).is_empty()
            && self.random.below(10) == 0;
        if dirty {
            fs::write(&changed, "not committed").expect("write");
        }
        self.log
            .push(format!("catchup, failing hook: {failing}, dirty: {dirty}"));

        let (_, dry) = self.plan();
        let start = self.fixture.git(&["rev-parse", "HEAD"]);
        let local = self.reachable(&self.fixture.work, "HEAD");
        let remote: BTreeMap<String, String> = self
            .fixture
            .git_in(
                &self.fixture.remote,
                &["for-each-ref", "--format=%(refname:short) %(objectname)"],
            )
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(name, tip)| (name.to_string(), tip.to_string()))
            .collect();
        let status = self.fixture.git(&["status", "--porcelain"]);
        let own: Vec<(String, String)> = self
            .untracked_names()
            .into_iter()
            .map(|name| {
                let text = fs::read_to_string(self.fixture.work.join(&name)).expect("read");
                (name, text)
            })
            .collect();

        let (repo, plan) = self.plan();
        self.same(&dry, &plan);
        let mut show = |_: &str| {};
        let mut runner = Runner {
            at_terminal: false,
            stop: &|| false,
            show: &mut show,
        };
        let outcome = execute(&repo, &plan, &mut runner);
        self.log
            .push(format!("-> {:?} {:?} {outcome:?}", plan.skip, plan.push));

        let now = self.fixture.git(&["rev-parse", "HEAD"]);
        let have = self.reachable(&self.fixture.work, "HEAD");
        self.check(local.is_subset(&have), "a local commit is gone");
        for (name, tip) in &remote {
            let after = self.reachable(&self.fixture.remote, name);
            self.check(after.contains(tip), &format!("{name} lost commits"));
            if PROTECTED.contains(&name.as_str()) {
                let at = self
                    .fixture
                    .git_in(&self.fixture.remote, &["rev-parse", name]);
                self.check(at == *tip, &format!("{name} moved"));
            }
        }
        let on_remote = self.reachable(&self.fixture.remote, "feat");
        // What a protected branch has arrives with the bases.
        let landed: BTreeSet<String> = PROTECTED
            .iter()
            .flat_map(|name| self.reachable(&self.fixture.remote, name))
            .collect();
        let back: Vec<_> = on_remote
            .intersection(&self.removed)
            .filter(|commit| !landed.contains(*commit))
            .collect();
        self.check(
            back.is_empty(),
            &format!("removed commits are back: {back:?}"),
        );
        self.check_content(&remote, &on_remote);
        for (name, text) in &own {
            let after = fs::read_to_string(self.fixture.work.join(name)).ok();
            self.check(after.as_ref() == Some(text), &format!("{name} changed"));
        }
        self.check(
            !self.fixture.work.join(".git/MERGE_HEAD").exists(),
            "MERGE_HEAD is left",
        );
        let after = self.fixture.git(&["status", "--porcelain"]);
        self.check(after == status, &format!("status: {status:?} -> {after:?}"));
        let end = match &outcome {
            Outcome::Done { head, pushed } => {
                self.check(now == head.to_string(), "not at the head it says");
                if let Some(skip) = &plan.skip {
                    self.check(now == start, "a skipped branch moved");
                    match skip {
                        Skip::Removed { .. } => "removed",
                        Skip::Conflict { .. } => "conflict",
                        Skip::InTheWay(_) => "in the way",
                        Skip::Changed { .. } => "changed",
                        Skip::Rewritten { .. } => "rewritten",
                        Skip::Ambiguous => "ambiguous",
                        _ => "skipped",
                    }
                } else if matches!(plan.push, Push::Unknowable { .. }) {
                    "unknowable"
                } else if *pushed == Pushed::Done {
                    self.check(on_remote.contains(&now), "not on the remote");
                    "pushed"
                } else if now == start {
                    "nothing"
                } else {
                    "moved"
                }
            }
            Outcome::Failed(_) => {
                self.check(failing, "failed without a failing hook");
                self.check(now == start, "a failed branch moved");
                "failed"
            }
            Outcome::Stale(why) => panic!("{why}"),
        };
        *self.seen.entry(end).or_default() += 1;
        if end == "pushed" && self.took {
            *self.seen.entry("pushed after reset --hard").or_default() += 1;
            self.took = false;
        }
        // The user takes what is on the remote, or the branch would be skipped from now on.
        let gives_in = ["removed", "conflict"].contains(&end) && self.random.below(2) == 0;

        if dirty {
            fs::write(&changed, kept.unwrap_or_default()).expect("write");
        }
        if failing {
            fs::remove_file(hook).expect("remove");
        }
        if gives_in {
            self.attempt(&["reset", "-q", "--keep", "origin/feat"]);
        }
    }

    fn same(&self, dry: &Plan, plan: &Plan) {
        let steps = |plan: &Plan| {
            plan.steps
                .iter()
                .map(|step| (step.name.clone(), step.commit, step.fast_forward))
                .collect::<Vec<_>>()
        };
        self.check(
            dry.skip == plan.skip && dry.push == plan.push && steps(dry) == steps(plan),
            &format!(
                "the dry run said {:?} {:?} {:?}, the run {:?} {:?} {:?}",
                dry.skip,
                dry.push,
                steps(dry),
                plan.skip,
                plan.push,
                steps(plan)
            ),
        );
    }

    fn check(&self, holds: bool, wrong: &str) {
        assert!(holds, "{wrong}\n  {}", self.log.join("\n  "));
    }
}

#[test]
fn random_histories_lose_nothing_and_bring_nothing_back() {
    let threads: Vec<_> = (0..THREADS)
        .map(|thread| {
            std::thread::spawn(move || {
                let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
                for seed in (thread..HISTORIES).step_by(usize::try_from(THREADS).expect("threads"))
                {
                    eprintln!("seed {seed}");
                    let mut history = History::new(seed);
                    for _ in 0..STEPS {
                        history.step();
                    }
                    history.catch_up();
                    for (end, count) in history.seen {
                        *seen.entry(end).or_default() += count;
                    }
                }
                seen
            })
        })
        .collect();
    let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
    for thread in threads {
        for (end, count) in thread.join().expect("a history failed") {
            *seen.entry(end).or_default() += count;
        }
    }
    eprintln!("{seen:?}");
    // The histories reach what the checks are about.
    for end in [
        "pushed",
        "removed",
        "unknowable",
        "conflict",
        "in the way",
        "failed",
        "pushed after reset --hard",
    ] {
        assert!(seen.contains_key(end), "no run ended as {end}: {seen:?}");
    }
}
