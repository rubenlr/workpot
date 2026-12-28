//! Random histories from a fixed seed for `catchup --rebase`: a stack of branches, a second clone
//! that pushes, replaces, removes and recreates, parents that land, and a user who amends, resets
//! and lets reflogs expire. After each run the checks ask git, not the library, whether anything
//! is lost, doubled or brought back.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    Outcome, Plan, Push, Pushed, Request, Restored, Runner, Session, Skip, Source, Why, execute,
};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

/// Few enough to take well under a minute. Between them they reach the rare ends: a copy of a
/// removed commit (5), commits left out of a parent that landed (4, 8, 22, 23) or was rewritten
/// (15, 21), empty ones (7, 8, 23), merge commits (9), a removed commit (10), a missing lease
/// (0, 16, 22).
const SEEDS: [u64; 14] = [0, 4, 5, 7, 8, 9, 10, 13, 14, 15, 16, 21, 22, 23];
const STEPS: u64 = 12;
const THREADS: usize = 7;
const OWN_FILES: [&str; 4] = ["u0", "u1", "k0.ign", "k1.ign"];

/// A xorshift generator: the same histories on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn one_in(&mut self, limit: u64) -> bool {
        self.below(limit) == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Merge,
    Rebase,
    RebasePush,
    Lease,
}

struct History {
    fixture: Fixture,
    other: PathBuf,
    random: Random,
    commits: u32,
    /// The branches under `feat`, the lowest first, that have not landed.
    parents: Vec<String>,
    /// What was committed on a parent: by the subject.
    of_parents: BTreeSet<String>,
    landed: BTreeSet<String>,
    squashed: BTreeSet<String>,
    rewritten: BTreeSet<String>,
    /// What somebody else took off `feat` on the remote.
    removed: BTreeSet<String>,
    /// The commits that `feat` had here, as long as its reflog tells of them.
    had: BTreeSet<String>,
    /// The user took the remote version with `reset --hard`, and nothing was pushed since.
    took: bool,
    log: Vec<String>,
    seen: BTreeMap<String, u32>,
}

/// What is looked at before a run, to compare with after it.
struct Before {
    head: String,
    /// The commits of the branch that `main` does not have, with their subjects.
    line: Vec<(String, String)>,
    status: String,
    own: Vec<(String, String)>,
    refs: String,
    remote: BTreeMap<String, String>,
    on_feat: BTreeSet<String>,
}

impl History {
    fn new(seed: u64) -> Self {
        let fixture = fixture();
        fixture.git(&["push", "-q", "origin", "main:release/1"]);
        let root = fixture.dir.path().to_path_buf();
        fixture.git(&["switch", "-q", "-c", "topic", "main"]);
        fixture.commit("topic");
        fixture.git(&["switch", "-q", "main"]);
        fixture.git(&["worktree", "add", "-q", "-b", "beside", "../beside"]);
        fixture.git(&["tag", "v1", "main"]);
        fs::write(fixture.work.join(".git/info/exclude"), "*.ign\n").expect("exclude");
        let mut history = Self {
            other: root.join("other"),
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            fixture,
            commits: 0,
            parents: Vec::new(),
            of_parents: BTreeSet::new(),
            landed: BTreeSet::new(),
            squashed: BTreeSet::new(),
            rewritten: BTreeSet::new(),
            removed: BTreeSet::new(),
            had: BTreeSet::new(),
            took: false,
            log: vec![format!("seed {seed}")],
            seen: BTreeMap::new(),
        };
        let depth = 1 + history.random.below(2);
        for level in 0..depth {
            let name = format!("p{level}");
            history.git(&["switch", "-q", "-c", &name]);
            for _ in 0..1 + history.random.below(2) {
                history.commit_on_parent();
            }
            history.git(&["push", "-q", "-u", "origin", &name]);
            history.parents.push(name);
        }
        history.git(&["switch", "-q", "-c", "feat"]);
        history.commit();
        history.git(&["push", "-q", "-u", "origin", "feat"]);
        history
            .fixture
            .git_in(&root, &["clone", "-q", "remote.git", "other"]);
        history
    }

    fn git(&mut self, args: &[&str]) -> String {
        self.log.push(args.join(" "));
        self.fixture.git(args)
    }

    fn theirs(&mut self, args: &[&str]) -> String {
        self.log.push(format!("other: {}", args.join(" ")));
        self.fixture.git_in(&self.other, args)
    }

    /// Git of the user that may refuse, as for a conflict or a file in the way.
    fn attempt_in(&mut self, folder: &Path, args: &[&str]) -> bool {
        let mut command = Command::new("git");
        common::isolate(&mut command, self.fixture.dir.path());
        let output = command
            .arg("-C")
            .arg(folder)
            .args(args)
            .output()
            .expect("git");
        self.log
            .push(format!("{}: {}", args.join(" "), output.status.success()));
        output.status.success()
    }

    fn attempt(&mut self, args: &[&str]) -> bool {
        let work = self.fixture.work.clone();
        self.attempt_in(&work, args)
    }

    /// A file of its own, now and then one of two that all sides change, or one that the user can
    /// have for themselves.
    fn file(&mut self) -> String {
        match self.random.below(12) {
            0 | 1 => format!("s{}", self.random.below(2)),
            2 => OWN_FILES[usize::try_from(self.random.below(4)).expect("index")].to_string(),
            _ => format!("f{}", self.commits),
        }
    }

    fn commit(&mut self) -> String {
        self.commits += 1;
        let mut file = self.file();
        // What the user has for themselves is not committed over.
        if self.untracked_names().contains(&file) {
            file = format!("f{}", self.commits);
        }
        fs::write(self.fixture.work.join(&file), format!("{}\n", self.commits)).expect("write");
        let subject = format!("c{}", self.commits);
        self.git(&["add", "-f", "--", &file]);
        self.git(&["commit", "-q", "--allow-empty", "-m", &subject]);
        subject
    }

    fn commit_on_parent(&mut self) {
        let subject = self.commit();
        self.of_parents.insert(subject);
    }

    fn untracked_names(&self) -> Vec<String> {
        OWN_FILES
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

    fn on_feat(&self) -> bool {
        self.fixture.git(&["symbolic-ref", "HEAD"]) == "refs/heads/feat"
    }

    fn remote_has(&self, branch: &str) -> bool {
        !self
            .fixture
            .git_in(&self.fixture.remote, &["branch", "--list", branch])
            .is_empty()
    }

    fn their_switch(&mut self, branch: &str) {
        self.theirs(&["fetch", "-q", "--prune"]);
        let at = format!("origin/{branch}");
        self.theirs(&["switch", "-q", "-C", branch, &at]);
    }

    fn their_commit(&mut self, branch: &str) {
        if !self.remote_has(branch) {
            return;
        }
        self.their_switch(branch);
        self.commits += 1;
        // Now and then the very change of the last commit of the user.
        let last = self
            .fixture
            .git(&["show", "--format=", "--name-only", "feat"]);
        let copy = last
            .lines()
            .next()
            .filter(|name| self.fixture.work.join(name).exists() && self.random.one_in(4));
        let (file, text) = match copy {
            Some(name) => (
                name.to_string(),
                self.fixture.git(&["show", &format!("feat:{name}")]) + "\n",
            ),
            None => (self.file(), format!("theirs {}\n", self.commits)),
        };
        fs::write(self.other.join(&file), text).expect("write");
        self.theirs(&["add", "-f", "--", &file]);
        let message = format!("t{}", self.commits);
        self.theirs(&["commit", "-q", "--allow-empty", "-m", &message]);
        self.theirs(&["push", "-q", "origin", branch]);
        if branch.starts_with('p') {
            self.of_parents.insert(message);
        }
    }

    fn subjects(&self, folder: &Path, range: &[&str]) -> BTreeSet<String> {
        let args = [&["log", "--format=%s"][..], range].concat();
        self.fixture
            .git_in(folder, &args)
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Somebody else removes or replaces the last commit of `feat` on the remote, or deletes the
    /// branch and creates it again without it.
    fn take_off(&mut self) {
        if !self.remote_has("feat") {
            return;
        }
        self.their_switch("feat");
        let own = self.theirs(&["rev-list", "--count", "HEAD", "--not", "origin/main"]);
        if own == "0" {
            return;
        }
        let before = self.subjects(&self.fixture.remote, &["feat"]);
        match self.random.below(3) {
            0 => {
                self.commits += 1;
                let message = format!("again {}", self.commits);
                self.theirs(&["commit", "-q", "--allow-empty", "--amend", "-m", &message]);
                self.theirs(&["push", "-q", "--force", "origin", "feat"]);
            }
            1 => {
                self.theirs(&["reset", "-q", "--hard", "HEAD^"]);
                self.theirs(&["push", "-q", "--force", "origin", "feat"]);
            }
            _ => {
                let kept = self.theirs(&["rev-parse", "HEAD^"]);
                self.theirs(&["push", "-q", "origin", ":feat"]);
                if self.random.one_in(2) {
                    self.git(&["fetch", "-q", "--prune"]);
                }
                self.theirs(&["push", "-q", "origin", &format!("{kept}:refs/heads/feat")]);
                self.git(&["fetch", "-q"]);
            }
        }
        let after = self.subjects(&self.fixture.remote, &["feat"]);
        self.removed.extend(before.difference(&after).cloned());
    }

    /// The host takes the lowest parent into `main`, and deletes it.
    fn land(&mut self) {
        let Some(name) = self.parents.first().cloned() else {
            return;
        };
        if !self.remote_has(&name) {
            return;
        }
        self.their_switch("main");
        let from = format!("origin/{name}");
        let work = self.other.clone();
        let subjects = self.subjects(&work, &[&format!("origin/main..{from}")]);
        let how = self.random.below(3);
        let done = match how {
            0 => {
                self.attempt_in(&work, &["merge", "-q", "--squash", &from]) && {
                    self.commits += 1;
                    let message = format!("squash {}", self.commits);
                    self.attempt_in(&work, &["commit", "-q", "-m", &message])
                }
            }
            1 => {
                self.commits += 1;
                let message = format!("land {}", self.commits);
                self.attempt_in(&work, &["merge", "-q", "--no-ff", "-m", &message, &from])
            }
            _ => self.attempt_in(&work, &["cherry-pick", &format!("origin/main..{from}")]),
        };
        if !done {
            self.theirs(&["reset", "-q", "--hard", "origin/main"]);
            self.attempt_in(&work, &["cherry-pick", "--abort"]);
            return;
        }
        self.theirs(&["push", "-q", "origin", "main"]);
        self.theirs(&["push", "-q", "origin", &format!(":{name}")]);
        self.parents.remove(0);
        self.landed.extend(subjects.iter().cloned());
        if how != 1 {
            self.squashed.extend(subjects);
        }
        if self.random.one_in(2) {
            self.git(&["fetch", "-q", "--prune"]);
        }
        if self.on_feat() && self.random.one_in(2) {
            self.attempt(&["branch", "-q", "-D", &name]);
        }
        // Mostly the user catches up soon after a parent has landed.
        if !self.random.one_in(4) {
            self.catch_up();
        }
    }

    fn change_parent(&mut self) {
        if self.parents.is_empty() {
            return;
        }
        let at = self.random.below(self.parents.len() as u64);
        let name = self.parents[usize::try_from(at).expect("index")].clone();
        if !self.attempt(&["switch", "-q", "--no-overwrite-ignore", &name]) {
            return;
        }
        match self.random.below(3) {
            0 => self.commit_on_parent(),
            1 => {
                let old = self.git(&["log", "-1", "--format=%s"]);
                self.commits += 1;
                let message = format!("amended {}", self.commits);
                self.git(&["commit", "-q", "--allow-empty", "--amend", "-m", &message]);
                if self.of_parents.contains(&old) {
                    self.rewritten.insert(old);
                    self.of_parents.insert(message);
                }
            }
            _ => {
                let had = self.subjects(&self.fixture.work, &["origin/main..HEAD"]);
                if !self.attempt(&["rebase", "-q", "origin/main"]) {
                    self.attempt(&["rebase", "--abort"]);
                } else {
                    self.rewritten.extend(had);
                }
            }
        }
        if self.random.one_in(2) && self.remote_has(&name) {
            self.attempt(&["push", "-q", "--force-with-lease", "origin", &name]);
        }
        self.git(&["switch", "-q", "--no-overwrite-ignore", "feat"]);
    }

    /// The user drops their own version for the one of the remote, and works on.
    fn take_theirs(&mut self) {
        if !self.on_feat() || !self.remote_has("feat") {
            return;
        }
        self.git(&["fetch", "-q"]);
        self.attempt(&["reset", "-q", "--hard", "origin/feat"]);
        self.took = true;
        self.commit();
        if self.random.one_in(2) {
            self.catch_up();
        }
    }

    /// The user makes one commit of all they have on top of the remote version.
    fn commit_again(&mut self) {
        if !self.on_feat() || !self.remote_has("feat") {
            return;
        }
        self.git(&["fetch", "-q"]);
        self.attempt(&["reset", "-q", "--soft", "origin/feat"]);
        self.commits += 1;
        let message = format!("again {}", self.commits);
        self.git(&["commit", "-q", "--allow-empty", "-m", &message]);
        if self.random.one_in(2) {
            self.catch_up();
        }
    }

    fn remember(&mut self) {
        let had = self.fixture.git(&["rev-list", "refs/heads/feat"]);
        self.had.extend(had.lines().map(str::to_string));
    }

    /// Content that was taken off `feat` after the branch had it here, and that no branch of the
    /// remote has, is not in what a run added to `feat`.
    fn check_content(&self, before: &Before) {
        let folder = &self.fixture.remote;
        let gone: BTreeSet<String> = self
            .had
            .iter()
            .filter(|commit| {
                let subject = self
                    .fixture
                    .git(&["log", "-1", "--format=%s", commit.as_str()]);
                self.removed.contains(&subject)
            })
            .flat_map(|commit| self.fixture.introduced(&self.fixture.work, commit))
            .collect();
        let there: BTreeSet<String> = before
            .remote
            .values()
            .flat_map(|tip| self.fixture.contents(folder, tip))
            .collect();
        let tips: Vec<&str> = before.remote.values().map(String::as_str).collect();
        let added = self.fixture.git_in(
            folder,
            &[&["rev-list", "feat", "--not"][..], &tips[..]].concat(),
        );
        for commit in added.lines() {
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
        self.remember();
        match self.random.below(100) {
            0..10 => {
                self.commit();
            }
            10..14 => {
                // Only the indentation of a file changes.
                if let Ok(text) = fs::read_to_string(self.fixture.work.join("s0"))
                    && !self.fixture.git(&["ls-files", "--", "s0"]).is_empty()
                {
                    fs::write(self.fixture.work.join("s0"), format!("  {text}")).expect("write");
                    self.commits += 1;
                    let message = format!("c{}", self.commits);
                    self.git(&["commit", "-q", "-am", &message]);
                }
            }
            14..17 => {
                self.commits += 1;
                let message = format!("e{}", self.commits);
                self.git(&["commit", "-q", "--allow-empty", "-m", &message]);
            }
            17..21 => {
                self.commits += 1;
                let message = format!("amended {}", self.commits);
                self.git(&["commit", "-q", "--allow-empty", "--amend", "-m", &message]);
            }
            21..24 => {
                if self.git(&["rev-list", "--count", "HEAD", "--not", "origin/main"]) != "0" {
                    self.attempt(&["reset", "-q", "--keep", "HEAD^"]);
                }
            }
            24..27 => {
                if !self.attempt(&["cherry-pick", "topic"]) {
                    self.attempt(&["cherry-pick", "--abort"]);
                }
            }
            27..35 => self.their_commit("feat"),
            35..40 => self.their_commit("main"),
            40..43 => {
                if let Some(name) = self.parents.last().cloned() {
                    self.their_commit(&name);
                }
            }
            43..48 => self.take_off(),
            48..56 => self.land(),
            56..68 => self.change_parent(),
            68..71 => {
                // Right ones and wrong ones, and mostly none.
                let base = ["origin/main", "topic", "p0", "p1", "", "", "", ""]
                    [usize::try_from(self.random.below(8)).expect("index")];
                if base.is_empty() {
                    self.attempt(&["config", "--unset-all", "branch.feat.base"]);
                } else {
                    self.git(&["config", "branch.feat.base", base]);
                }
            }
            71 => {
                // What only the reflog told of is forgotten with it.
                self.had.clear();
                if self.random.one_in(2) {
                    self.git(&["reflog", "expire", "--expire=all", "refs/heads/feat"]);
                } else if self.fixture.work.join(".git/logs/refs/heads/feat").exists() {
                    self.log.push("delete the reflog of feat".to_string());
                    fs::remove_file(self.fixture.work.join(".git/logs/refs/heads/feat"))
                        .expect("remove");
                }
            }
            72..79 => {
                let name = OWN_FILES[usize::try_from(self.random.below(4)).expect("index")];
                if !self.fixture.work.join(name).exists() {
                    fs::write(self.fixture.work.join(name), "for myself").expect("write");
                    self.log.push(format!("write {name}"));
                }
            }
            79..84 => self.take_theirs(),
            84..87 => self.commit_again(),
            _ => self.catch_up(),
        }
    }

    fn plan(&self, mode: Mode) -> (Repo, Plan) {
        let repo = Repo::discover(&self.fixture.work).expect("repo");
        let session = Session::start(&repo).expect("start");
        let patience = Patience {
            limit: Duration::from_secs(60),
            wanted: &|| true,
        };
        let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
        let branches = Branches::read(&repo, &[]).expect("branches");
        let request = Request {
            push: matches!(mode, Mode::RebasePush | Mode::Lease) || mode == Mode::Merge,
            fetched: true,
            unfetched: &unfetched,
        };
        let plan = match mode {
            Mode::Merge => session.plan(&repo, &branches, &request),
            _ => session.plan_rebase(&repo, &branches, &request, mode == Mode::Lease),
        }
        .expect("plan");
        (repo, plan)
    }

    fn look(&self) -> Before {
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
        let line = self
            .fixture
            .git(&["log", "--format=%H %s", "HEAD", "--not", "origin/main"])
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(commit, subject)| (commit.to_string(), subject.to_string()))
            .collect();
        Before {
            head: self.fixture.git(&["rev-parse", "HEAD"]),
            line,
            status: self.fixture.git(&["status", "--porcelain"]),
            own: self
                .untracked_names()
                .into_iter()
                .map(|name| {
                    let text = fs::read_to_string(self.fixture.work.join(&name)).expect("read");
                    (name, text)
                })
                .collect(),
            refs: self.other_refs(),
            on_feat: if remote.contains_key("feat") {
                self.subjects(&self.fixture.remote, &["feat"])
            } else {
                BTreeSet::new()
            },
            remote,
        }
    }

    /// Every ref that a run must not move.
    fn other_refs(&self) -> String {
        let refs = self.fixture.git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/tags",
        ]);
        let others: Vec<&str> = refs
            .lines()
            .filter(|line| !line.starts_with("refs/heads/feat "))
            .collect();
        let beside = self.fixture.dir.path().join("beside");
        format!(
            "{}\n{}",
            others.join("\n"),
            self.fixture
                .git_in(&beside, &["status", "--porcelain=v2", "--branch"])
        )
    }

    /// The change of a commit, without what only names places.
    fn change(&self, commit: &str) -> Vec<String> {
        self.fixture
            .git(&["show", "--format=", "-U0", "--no-renames", commit])
            .lines()
            .filter(|line| !line.starts_with("index ") && !line.starts_with("@@"))
            .filter(|line| line.starts_with('+') || line.starts_with('-'))
            .map(str::to_string)
            .collect()
    }

    /// Whether `copy` has each file that `commit` changed as `commit` left it: so it is when the
    /// new base had a part of a commit that was made of all there was after a `reset --soft`.
    fn same_files(&self, commit: &str, copy: &str) -> bool {
        self.fixture
            .git(&["show", "--format=", "--name-only", "--no-renames", commit])
            .lines()
            .all(|file| {
                let at = |rev: &str| self.fixture.git(&["ls-tree", rev, "--", file]);
                at(copy) == at(commit)
            })
    }

    fn check(&self, holds: bool, wrong: &str) {
        assert!(holds, "{wrong}\n  {}", self.log.join("\n  "));
    }

    fn count(&mut self, what: &str) {
        *self.seen.entry(what.to_string()).or_default() += 1;
    }

    fn catch_up(&mut self) {
        if !self.on_feat() {
            return;
        }
        let mode = match self.random.below(20) {
            0 => Mode::Merge,
            1..8 => Mode::Rebase,
            8..13 => Mode::RebasePush,
            _ => Mode::Lease,
        };
        let failing = self.random.one_in(12);
        // Asked before each step, and after the last.
        let stop_at = self.random.one_in(12).then(|| self.random.below(3));
        let hook = self.fixture.work.join(".git/hooks/prepare-commit-msg");
        if failing {
            fs::create_dir_all(hook.parent().expect("folder")).expect("hooks");
            fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        self.log.push(format!(
            "catchup {mode:?}, failing hook: {failing}, stop at: {stop_at:?}"
        ));
        let tracking = |history: &Self| history.fixture.git(&["for-each-ref", "refs/remotes"]);
        let known = tracking(self);
        let (_, dry) = self.plan(mode);
        // When its fetch changed what is known of the remote, the run after it knows less: a
        // parent that the fetch has pruned is remembered by that run only.
        let comparable = tracking(self) == known;
        self.remember();
        let before = self.look();
        let (repo, plan) = self.plan(mode);
        if comparable {
            self.same(&dry, &plan);
            self.count("dry run compared");
        }
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            stop_at.is_some_and(|at| asked.get() > at)
        };
        let mut show = |_: &str| {};
        let mut runner = Runner {
            at_terminal: false,
            stop: &stop,
            show: &mut show,
        };
        let outcome = execute(&repo, &plan, &mut runner);
        self.log.push(format!(
            "-> {:?} {:?} {:?} {outcome:?}",
            plan.skip, plan.push, plan.left_out
        ));
        if failing {
            fs::remove_file(&hook).expect("remove");
        }
        self.judge(mode, &before, &plan, &outcome);
        // Running again changes nothing.
        if matches!(outcome, Outcome::Done { .. }) && stop_at.is_none() && !failing {
            let once = (
                self.fixture.git(&["rev-parse", "HEAD"]),
                self.fixture.git_in(&self.fixture.remote, &["for-each-ref"]),
            );
            let (repo, plan) = self.plan(mode);
            let mut show = |_: &str| {};
            let mut runner = Runner {
                at_terminal: false,
                stop: &|| false,
                show: &mut show,
            };
            let outcome = execute(&repo, &plan, &mut runner);
            let twice = (
                self.fixture.git(&["rev-parse", "HEAD"]),
                self.fixture.git_in(&self.fixture.remote, &["for-each-ref"]),
            );
            self.check(
                once == twice,
                &format!("a second run changed something: {outcome:?}"),
            );
        }
        // The user takes what is on the remote, or the branch would be skipped from now on.
        let stuck = matches!(
            plan.skip,
            Some(Skip::Removed { .. } | Skip::Rewritten { .. } | Skip::Conflict { .. })
        ) || matches!(plan.push, Push::TakenOff { .. } | Push::Diverged { .. });
        if stuck && self.random.one_in(2) && self.remote_has("feat") {
            self.attempt(&["reset", "-q", "--keep", "origin/feat"]);
        }
        match plan.skip {
            // Or settles the doubt about the base, or flattens the merges.
            Some(Skip::Ambiguous) if self.random.one_in(2) => {
                self.git(&["config", "branch.feat.base", "origin/main"]);
            }
            Some(Skip::Merges(_))
                if self.random.one_in(2) && !self.attempt(&["rebase", "origin/main"]) =>
            {
                self.attempt(&["rebase", "--abort"]);
            }
            _ => {}
        }
        // Or runs what the message says, once they have looked.
        if let Some(Skip::Uncertain { command, .. }) = &plan.skip
            && self.random.one_in(2)
        {
            let args: Vec<&str> = command
                .split(' ')
                .skip(1)
                .map(|arg| arg.trim_matches('\''))
                .collect();
            if !self.attempt(&args) {
                self.attempt(&["rebase", "--abort"]);
            }
        }
    }

    fn judge(&mut self, mode: Mode, before: &Before, plan: &Plan, outcome: &Outcome) {
        let now = self.fixture.git(&["rev-parse", "HEAD"]);
        for (name, text) in &before.own {
            let after = fs::read_to_string(self.fixture.work.join(name)).ok();
            self.check(after.as_ref() == Some(text), &format!("{name} changed"));
        }
        self.check(
            !self.fixture.work.join(".git/rebase-merge").exists()
                && !self.fixture.work.join(".git/MERGE_HEAD").exists(),
            "an operation is left in progress",
        );
        self.check(self.on_feat(), "HEAD left the branch");
        let status = self.fixture.git(&["status", "--porcelain"]);
        self.check(
            status == before.status,
            &format!("status: {:?} -> {status:?}", before.status),
        );
        let refs = self.other_refs();
        self.check(refs == before.refs, &format!("{} -> {refs}", before.refs));
        let pushed = matches!(
            outcome,
            Outcome::Done {
                pushed: Pushed::Done,
                ..
            }
        );
        for (name, tip) in &before.remote {
            let at = self
                .fixture
                .git_in(&self.fixture.remote, &["rev-parse", name]);
            self.check(
                name == "feat" && pushed || at == *tip,
                &format!("{name} moved"),
            );
        }
        let mut left: BTreeMap<String, Why> = plan
            .left_out
            .iter()
            .map(|out| (out.commit.to_string(), out.why))
            .collect();
        left.extend(
            plan.emptied()
                .into_iter()
                .map(|out| (out.commit.to_string(), out.why)),
        );
        let left_subjects: BTreeSet<String> = left
            .keys()
            .map(|commit| self.fixture.git(&["log", "-1", "--format=%s", commit]))
            .collect();
        match outcome {
            Outcome::Done { head, .. } => {
                self.check(now == head.to_string(), "not at the head it says");
                if plan.skip.is_some() {
                    self.check(now == before.head, "a skipped branch moved");
                }
            }
            Outcome::Failed(failure) => {
                self.check(now == before.head, "a failed branch moved");
                self.check(
                    matches!(failure.restored, Restored::AtStart { .. }),
                    "not back at the start",
                );
                self.check(!pushed, "pushed after a failure");
            }
            Outcome::Stale(why) => panic!("{why}"),
        }
        let done = matches!(outcome, Outcome::Done { .. }) && plan.skip.is_none();
        if done {
            self.judge_kept(before, plan, &left, &left_subjects);
        }
        let rebased = done && plan.steps.iter().any(|step| step.rebase.is_some());
        if rebased && now != before.head {
            let onto = plan
                .steps
                .iter()
                .rev()
                .find(|step| step.rebase.is_some())
                .expect("a step")
                .commit
                .to_string();
            let made = self
                .fixture
                .git(&["log", "--format=%s", &now, "--not", &onto]);
            let made: Vec<&str> = made.lines().collect();
            let onto_main = plan
                .steps
                .iter()
                .any(|step| step.source == Source::Base && step.name == "origin/main");
            for subject in &made {
                self.check(
                    !(onto_main && self.squashed.contains(*subject)),
                    &format!("{subject} landed by a squash and is replayed"),
                );
                let had = before.line.iter().filter(|(_, s)| s == subject).count();
                let have = made.iter().filter(|s| *s == subject).count();
                self.check(have <= had.max(1), &format!("{subject} is there twice"));
            }
        }
        // Nobody else's commit leaves the remote, and nothing that was removed comes back. What
        // another branch of the remote has was not removed from it, and arrives with the bases.
        let others: Vec<&str> = before
            .remote
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "feat")
            .collect();
        let landed = self.subjects(&self.fixture.remote, &others);
        if self.remote_has("feat") {
            let on_feat = self.subjects(&self.fixture.remote, &["feat"]);
            if pushed {
                self.check_content(before);
                for subject in before.on_feat.iter().filter(|s| s.starts_with('t')) {
                    self.check(
                        on_feat.contains(subject)
                            || landed.contains(subject)
                            || left_subjects.contains(subject),
                        &format!("{subject} of somebody else is gone from the remote"),
                    );
                }
                let back: Vec<&String> = on_feat
                    .intersection(&self.removed)
                    .filter(|s| !landed.contains(*s) && !before.on_feat.contains(*s))
                    .collect();
                self.check(
                    back.is_empty(),
                    &format!("removed commits are back: {back:?}"),
                );
            }
        }
        self.tally(mode, before, &now, plan, outcome, &left);
    }

    /// Each commit of the branch is in the result with its change, or listed as left out.
    fn judge_kept(
        &self,
        before: &Before,
        plan: &Plan,
        left: &BTreeMap<String, Why>,
        left_subjects: &BTreeSet<String>,
    ) {
        let kept = self.subjects(&self.fixture.work, &["HEAD"]);
        for (commit, subject) in &before.line {
            if let Some(&why) = left.get(commit) {
                self.judge_left_out(commit, subject, why, plan);
                continue;
            }
            // A commit of a merge or of an update can be left out by its copy.
            self.check(
                kept.contains(subject) || left_subjects.contains(subject),
                &format!("{subject} is lost"),
            );
            let copy = self.fixture.git(&[
                "log",
                "--format=%H",
                "--fixed-strings",
                &format!("--grep={subject}"),
                "HEAD",
            ]);
            let same = copy.lines().any(|copy| {
                self.fixture.git(&["log", "-1", "--format=%s", copy]) == *subject
                    && (self.change(copy) == self.change(commit)
                        || subject.starts_with("again ") && self.same_files(commit, copy))
            });
            self.check(
                same || left_subjects.contains(subject),
                &format!("the change of {subject} is not the same"),
            );
        }
    }

    fn judge_left_out(&self, commit: &str, subject: &str, why: Why, plan: &Plan) {
        match why {
            // A commit whose work landed by itself, among those of a parent, is listed with them.
            Why::Finished => self.check(
                self.of_parents.contains(subject)
                    || self.landed.contains(subject)
                    || self.base_has_change(commit, plan),
                &format!("{subject} is of no parent that has landed"),
            ),
            Why::Rewritten => self.check(
                self.of_parents.contains(subject),
                &format!("{subject} is of no parent"),
            ),
            Why::Empty => self.check(
                self.base_has_change(commit, plan),
                &format!("the new base has not the change of {subject}"),
            ),
        }
    }

    /// Each file that `commit` changed is in a new base as it left it, or a commit there has the
    /// very change.
    fn base_has_change(&self, commit: &str, plan: &Plan) -> bool {
        let files = self
            .fixture
            .git(&["show", "--format=", "--name-only", "--no-renames", commit]);
        let change = self.change(commit);
        plan.steps.iter().any(|step| {
            let onto = step.commit.to_string();
            let same_files = files.lines().all(|file| {
                let at = |rev: &str| self.fixture.git(&["ls-tree", rev, "--", file]);
                at(&onto) == at(commit)
            });
            same_files
                || self
                    .fixture
                    .git(&["log", "--format=%H", "-40", &onto])
                    .lines()
                    .any(|other| self.change(other) == change)
        })
    }

    fn tally(
        &mut self,
        mode: Mode,
        before: &Before,
        now: &str,
        plan: &Plan,
        outcome: &Outcome,
        left: &BTreeMap<String, Why>,
    ) {
        self.count(&format!("run {mode:?}"));
        if let Some(skip) = &plan.skip {
            let name = format!("{skip:?}");
            let name = name.split([' ', '(']).next().unwrap_or_default();
            self.count(&format!("skip {name}"));
            return;
        }
        match outcome {
            Outcome::Failed(_) => self.count("failed"),
            _ if now == before.head => self.count("unmoved"),
            _ if mode == Mode::Merge => self.count("merged"),
            _ => {
                self.count("rebased");
                for why in left.values() {
                    self.count(&format!("left out {why:?}"));
                }
                if !left.is_empty() {
                    self.count("rebased with left out");
                }
            }
        }
        if matches!(
            outcome,
            Outcome::Done {
                pushed: Pushed::Done,
                ..
            }
        ) {
            if self.took {
                self.count("pushed after reset --hard");
                self.took = false;
            }
            self.count(match plan.push {
                Push::Lease { .. } => "pushed with lease",
                _ => "pushed",
            });
        } else if plan.push.refused() {
            let name = format!("{:?}", plan.push);
            let name = name.split(' ').next().unwrap_or_default();
            self.count(&format!("push {name}"));
        }
    }

    fn same(&self, dry: &Plan, plan: &Plan) {
        let steps = |plan: &Plan| {
            plan.steps
                .iter()
                .map(|step| (step.name.clone(), step.commit, step.rebase.clone()))
                .collect::<Vec<_>>()
        };
        self.check(
            dry.skip == plan.skip
                && dry.push == plan.push
                && dry.left_out == plan.left_out
                && steps(dry) == steps(plan),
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
}

#[test]
fn random_histories_lose_nothing_in_a_rebase() {
    let next = std::sync::Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            let next = std::sync::Arc::clone(&next);
            std::thread::spawn(move || {
                let mut seen: BTreeMap<String, u32> = BTreeMap::new();
                // A free thread takes the next seed: the histories differ a lot in length.
                while let Some(&seed) = SEEDS.get(next.fetch_add(1, Ordering::Relaxed)) {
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
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for thread in threads {
        for (end, count) in thread.join().expect("a history failed") {
            *seen.entry(end).or_default() += count;
        }
    }
    eprintln!("{seen:?}");
    // The histories reach what the checks are about.
    for end in [
        "rebased",
        "rebased with left out",
        "left out Finished",
        "left out Rewritten",
        "left out Empty",
        "pushed with lease",
        "failed",
        "skip Uncertain",
        "skip NeedsLease",
        "pushed after reset --hard",
    ] {
        assert!(seen.contains_key(end), "no run ended as {end}: {seen:?}");
    }
}
