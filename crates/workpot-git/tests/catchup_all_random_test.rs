//! Random stacks of branches from a fixed seed, with somebody else who pushes, removes,
//! force-pushes and squashes, worktrees in every state, and `catchup --all` runs in between,
//! some of them stopped. After each run the test looks for itself at what git has.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Fixture, fixture};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    AllSession, Excluded, LeftAlone, Outcome, Push, Pushed, Request, Runner, Skip,
    remove_left_worktrees,
};
use workpot_git::fetch::{Asking, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::Patience;

const HISTORIES: u64 = 6;
const ROUNDS: u64 = 2;
const STEPS: u64 = 6;
const THREADS: u64 = 6;

/// A xorshift generator: the same histories on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn pick(&mut self, limit: usize) -> usize {
        usize::try_from(self.below(limit as u64)).expect("index")
    }
}

struct Node {
    name: String,
    /// The branch that it was made on; `None` for `main`.
    parent: Option<usize>,
    /// Somebody else made it, and the user has added nothing.
    theirs: bool,
    squashed: bool,
    /// Its worktree, when it has one.
    worktree: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
struct How {
    push: bool,
    rebase: Option<bool>,
}

/// What a run said of one branch.
#[derive(Debug)]
struct Said {
    name: String,
    skip: Option<Skip>,
    push: Push,
    steps: Vec<String>,
    outcome: Option<Outcome>,
}

struct Ran {
    branches: Vec<Said>,
    left_alone: Vec<LeftAlone>,
    stopped: bool,
}

/// What git has at one moment.
struct Seen {
    local: BTreeMap<String, String>,
    remote: BTreeMap<String, String>,
    /// The worktrees of the user: folder and branch.
    worktrees: String,
    /// The status of each worktree that is there, and what its own files hold.
    files: Vec<String>,
}

struct History {
    fixture: Fixture,
    other: PathBuf,
    random: Random,
    commits: u32,
    nodes: Vec<Node>,
    /// The subjects of the commits that somebody took off the remote.
    removed: BTreeSet<String>,
    log: Vec<String>,
    seen: BTreeMap<&'static str, u32>,
}

const OTHER: &str = "Other <other@example.com>";

fn commit_of<'r>(repo: &'r git2::Repository, rev: &str) -> git2::Commit<'r> {
    let found = repo.revparse_single(rev).expect("revision");
    found.peel_to_commit().expect("commit")
}

impl History {
    fn new(seed: u64) -> Self {
        let fixture = fixture();
        let root = fixture.dir.path().to_path_buf();
        fixture.git_in(&root, &["clone", "-q", "remote.git", "other"]);
        // Upkeep that git starts after commits, fetches and pushes, a process each time.
        for folder in ["work", "other", "remote.git"] {
            let folder = root.join(folder);
            fixture.git_in(&folder, &["config", "maintenance.auto", "false"]);
            fixture.git_in(&folder, &["config", "gc.auto", "0"]);
            fixture.git_in(&folder, &["config", "receive.autogc", "false"]);
        }
        fs::write(fixture.work.join(".git/info/exclude"), "*.ign\n").expect("exclude");
        fs::write(fixture.work.join("u.ign"), "ignored").expect("write");
        fs::write(fixture.work.join("u0"), "untracked").expect("write");
        let mut history = Self {
            other: root.join("other"),
            fixture,
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            commits: 0,
            nodes: Vec::new(),
            removed: BTreeSet::new(),
            log: Vec::new(),
            seen: BTreeMap::new(),
        };
        for _ in 0..4 + history.random.below(5) {
            history.branch();
        }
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

    /// Git that may refuse, as for a conflict.
    fn attempt(&mut self, folder: &std::path::Path, args: &[&str]) -> bool {
        let mut command = std::process::Command::new("git");
        common::isolate(&mut command, self.fixture.dir.path());
        let output = command
            .arg("-C")
            .arg(folder)
            .args(args)
            .output()
            .expect("git");
        let done = output.status.success();
        self.log.push(format!("{}: {done}", args.join(" ")));
        done
    }

    /// Commit a file in `folder`: of its own, or now and then one that others change too.
    fn commit_in(&mut self, folder: &std::path::Path, author: Option<&str>) {
        self.commits += 1;
        let kind = if author.is_some() { "t" } else { "c" };
        let message = format!("{kind}{}", self.commits);
        let file = if self.random.below(8) == 0 {
            "shared".to_string()
        } else {
            format!("f{}", self.commits)
        };
        fs::write(folder.join(&file), &message).expect("write");
        let mut args = vec!["commit", "-q", "-m", &message];
        if let Some(author) = author {
            args.extend(["--author", author]);
        }
        self.log.push(format!("{message}: {file}"));
        self.fixture.git_in(folder, &["add", "-f", "--", &file]);
        self.fixture.git_in(folder, &args);
    }

    /// A new branch, on `main` or on one that is there.
    fn branch(&mut self) {
        let name = format!("b{}", self.nodes.len());
        let parent = (!self.nodes.is_empty() && self.random.below(3) > 0)
            .then(|| self.random.pick(self.nodes.len()))
            .filter(|&p| !self.nodes[p].squashed && self.nodes[p].worktree.is_none());
        let from = parent.map_or_else(|| "main".to_string(), |p| self.nodes[p].name.clone());
        let theirs = parent.is_none() && self.random.below(6) == 0;
        let author = theirs.then_some(OTHER);
        self.git(&["switch", "-q", "-c", &name, &from]);
        let work = self.fixture.work.clone();
        for _ in 0..=self.random.below(2) {
            self.commit_in(&work, author);
        }
        // Now and then another branch is merged in.
        if !theirs && !self.nodes.is_empty() && self.random.below(6) == 0 {
            let other = self.nodes[self.random.pick(self.nodes.len())].name.clone();
            if !self.attempt(&work, &["merge", "-q", "--no-ff", "--no-edit", &other]) {
                self.attempt(&work, &["merge", "--abort"]);
            }
        }
        if self.random.below(5) > 0 {
            self.git(&["push", "-q", "-u", "origin", &name]);
        }
        self.git(&["switch", "-q", "main"]);
        self.nodes.push(Node {
            name,
            parent,
            theirs,
            squashed: false,
            worktree: None,
        });
    }

    fn on_remote(&self, name: &str) -> bool {
        let refname = format!("refs/heads/{name}");
        !self
            .fixture
            .git_in(&self.fixture.remote, &["for-each-ref", &refname])
            .is_empty()
    }

    /// Somebody else checks out what the remote has of `name`.
    fn their_switch(&mut self, name: &str) {
        self.theirs(&["fetch", "-q", "--prune"]);
        self.theirs(&["switch", "-q", "-C", name, &format!("origin/{name}")]);
    }

    fn their_commit(&mut self, name: &str) {
        self.their_switch(name);
        let other = self.other.clone();
        self.commit_in(&other, Some(OTHER));
        self.theirs(&["push", "-q", "origin", name]);
    }

    /// The subjects of the commits, without merges, that `from` has and `hidden` does not.
    /// Read in this process: the checks ask often.
    fn subjects(&self, folder: &std::path::Path, from: &str, hidden: Option<&str>) -> Vec<String> {
        let repo = git2::Repository::open(folder).expect("open");
        let id = |rev: &str| commit_of(&repo, rev).id();
        let mut walk = repo.revwalk().expect("walk");
        walk.set_sorting(git2::Sort::TOPOLOGICAL).expect("sort");
        walk.push(id(from)).expect("from");
        if let Some(hidden) = hidden {
            walk.hide(id(hidden)).expect("hidden");
        }
        walk.map(|commit| repo.find_commit(commit.expect("commit")).expect("found"))
            .filter(|commit| commit.parent_count() < 2)
            .map(|commit| {
                commit
                    .summary()
                    .expect("UTF-8")
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    /// Somebody else takes the last commit off a branch.
    fn take_off(&mut self, name: &str) {
        self.their_switch(name);
        let own = self.subjects(&self.other, "HEAD", Some("origin/main"));
        if own.len() < 2 {
            return;
        }
        let gone = self.subjects(&self.other, "HEAD", Some("HEAD^"));
        self.removed.extend(gone);
        self.theirs(&["reset", "-q", "--hard", "HEAD^"]);
        self.theirs(&["push", "-q", "--force", "origin", name]);
    }

    /// The host squashes a branch into `main` and deletes it.
    fn squash(&mut self, at: usize) {
        let name = self.nodes[at].name.clone();
        self.their_switch("main");
        let other = self.other.clone();
        let upstream = format!("origin/{name}");
        let local = self.fixture.git(&["rev-parse", &name]);
        if local != self.theirs(&["rev-parse", &upstream])
            || !self.attempt(&other, &["merge", "-q", "--squash", &upstream])
        {
            self.attempt(&other, &["reset", "-q", "--hard"]);
            return;
        }
        let message = format!("squash {name}");
        self.theirs(&["commit", "-q", "--allow-empty", "-m", &message]);
        self.theirs(&["push", "-q", "origin", "main"]);
        self.theirs(&["push", "-q", "origin", &format!(":{name}")]);
        self.nodes[at].squashed = true;
    }

    /// Where the user commits to the branch.
    fn folder_of(&mut self, at: usize) -> Option<PathBuf> {
        match &self.nodes[at].worktree {
            Some(folder) => folder.exists().then(|| folder.clone()),
            None => {
                let name = self.nodes[at].name.clone();
                self.git(&["switch", "-q", &name]);
                Some(self.fixture.work.clone())
            }
        }
    }

    fn add_worktree(&mut self, at: usize) {
        if self.nodes[at].worktree.is_some() {
            return;
        }
        let name = self.nodes[at].name.clone();
        let folder = self.fixture.dir.path().join(format!("wt-{name}"));
        let path = folder.to_string_lossy().into_owned();
        self.git(&["worktree", "add", "-q", &path, &name]);
        match self.random.below(5) {
            0 | 3 => {
                // A change of a file that is tracked.
                let tracked = self.fixture.git_in(&folder, &["ls-files"]);
                let file = tracked.lines().next().expect("a tracked file");
                fs::write(folder.join(file), "not committed").expect("write");
            }
            1 => {
                self.git(&["worktree", "lock", &path]);
            }
            2 => fs::remove_dir_all(&folder).expect("remove"),
            _ => fs::write(folder.join("w.ign"), "ignored").expect("write"),
        }
        self.nodes[at].worktree = Some(fs::canonicalize(&folder).unwrap_or(folder));
    }

    fn step(&mut self) {
        let at = self.random.pick(self.nodes.len());
        let name = self.nodes[at].name.clone();
        match self.random.below(12) {
            0 | 1 => self.their_commit("main"),
            2 if self.on_remote(&name) => self.their_commit(&name),
            3 if self.on_remote(&name) => self.take_off(&name),
            4 if self.on_remote(&name) && !self.nodes[at].theirs => self.squash(at),
            5 if self.on_remote(&name) && self.random.below(2) == 0 => {
                let own = self.subjects(&self.fixture.remote, &name, Some("main"));
                self.removed.extend(own);
                self.theirs(&["push", "-q", "origin", &format!(":{name}")]);
            }
            6 if !self.nodes[at].theirs && self.nodes[at].worktree.is_none() => {
                // The user rebases a parent by hand; its children stay on what it was.
                let work = self.fixture.work.clone();
                if !self.attempt(&work, &["rebase", "-q", "origin/main", &name]) {
                    self.attempt(&work, &["rebase", "--abort"]);
                }
                self.git(&["switch", "-q", "-f", "main"]);
            }
            7 | 8 if !self.nodes[at].theirs && !self.nodes[at].squashed => {
                if let Some(folder) = self.folder_of(at) {
                    self.commit_in(&folder, None);
                    if self.nodes[at].worktree.is_none() {
                        self.git(&["switch", "-q", "main"]);
                    }
                }
            }
            9 | 10 => self.add_worktree(at),
            11 if self.nodes.len() < 8 => self.branch(),
            // What does not fit the branch.
            _ => {}
        }
    }

    fn how(&mut self) -> How {
        let rebase = (self.random.below(2) == 0).then(|| self.random.below(2) == 0);
        How {
            // A lease is only for a push.
            push: rebase == Some(true) || self.random.below(2) == 0,
            rebase,
        }
    }

    /// One run; it is stopped at the `stop_at`th time that it asks.
    fn run(&self, how: How, dry_run: bool, stop_at: Option<u64>) -> Ran {
        let repo = Repo::discover(&self.fixture.work).expect("repo");
        let session = AllSession::start(&repo).expect("start");
        let patience = Patience {
            limit: Duration::from_secs(60),
            wanted: &|| true,
        };
        let unfetched = fetch_all(&repo, Asking::Nobody(patience)).expect("fetch");
        let branches = Branches::read(&repo, &[]).expect("branches");
        let request = Request {
            push: how.push,
            fetched: true,
            unfetched: &unfetched,
        };
        if !dry_run {
            remove_left_worktrees(&repo).expect("left worktrees");
        }
        let recorded = session.record(&repo, &branches, dry_run).expect("record");
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            stop_at.is_some_and(|at| asked.get() >= at)
        };
        let mut show = |_: &str| {};
        let mut runner = Runner {
            at_terminal: false,
            stop: &stop,
            show: &mut show,
        };
        let mut done = Vec::new();
        recorded
            .run(
                &repo,
                &branches,
                &request,
                how.rebase,
                (!dry_run).then_some(&mut runner),
                &mut |branch| {
                    done.push(Said {
                        name: branch.name.clone(),
                        skip: branch.plan.skip.clone(),
                        push: branch.plan.push.clone(),
                        steps: branch.plan.steps.iter().map(|s| s.name.clone()).collect(),
                        outcome: branch.outcome.clone(),
                    });
                    assert_eq!(branch.kept, None, "{}", branch.name);
                },
            )
            .expect("run");
        Ran {
            branches: done,
            left_alone: recorded.left_alone().to_vec(),
            stopped: stop_at.is_some_and(|at| asked.get() >= at),
        }
    }

    fn refs(&self, folder: &std::path::Path) -> BTreeMap<String, String> {
        let args = [
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
        ];
        self.fixture
            .git_in(folder, &args)
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(name, tip)| (name.to_string(), tip.to_string()))
            .collect()
    }

    fn look(&self) -> Seen {
        let listed = self.fixture.git(&["worktree", "list", "--porcelain"]);
        let worktrees = listed
            .lines()
            .filter(|line| !line.starts_with("HEAD "))
            .collect::<Vec<_>>()
            .join("\n");
        let folders = std::iter::once(self.fixture.work.clone())
            .chain(self.nodes.iter().filter_map(|node| node.worktree.clone()));
        let files = folders
            .filter(|folder| folder.exists())
            .map(|folder| {
                let status = self.fixture.git_in(&folder, &["status", "--porcelain"]);
                let own: Vec<_> = ["u0", "u.ign", "w.ign"]
                    .iter()
                    .map(|name| fs::read_to_string(folder.join(name)).ok())
                    .collect();
                let changed = self.fixture.git_in(&folder, &["diff", "HEAD", "--stat"]);
                format!("{}: {status:?} {changed:?} {own:?}", folder.display())
            })
            .collect();
        Seen {
            local: self.refs(&self.fixture.work),
            remote: self.refs(&self.fixture.remote),
            worktrees,
            files,
        }
    }

    /// The files of one commit each that `rev` has.
    fn own_files(&self, rev: &str) -> BTreeSet<String> {
        let repo = git2::Repository::open(&self.fixture.work).expect("open");
        let tree = commit_of(&repo, rev).tree().expect("tree");
        tree.iter()
            .filter_map(|entry| entry.name().ok().map(str::to_string))
            .filter(|name| name.starts_with('f'))
            .collect()
    }

    fn contains(&self, rev: &str, ancestor: &str) -> bool {
        let repo = git2::Repository::open(&self.fixture.work).expect("open");
        let (tip, below) = (commit_of(&repo, rev).id(), commit_of(&repo, ancestor).id());
        tip == below || repo.graph_descendant_of(tip, below).expect("graph")
    }

    fn check(&self, holds: bool, wrong: &str) {
        assert!(holds, "{wrong}\n  {}", self.log.join("\n  "));
    }

    /// What holds after every run, stopped or not.
    fn check_run(&self, how: How, ran: &Ran, before: &Seen) {
        let after = self.look();
        self.check(
            after.worktrees == before.worktrees,
            &format!("worktrees: {} -> {}", before.worktrees, after.worktrees),
        );
        self.check(
            !after.worktrees.contains("workpot-git-catchup"),
            "left over",
        );
        self.check(
            after.files == before.files,
            &format!("files: {:?} -> {:?}", before.files, after.files),
        );
        self.check(
            after.local.keys().eq(before.local.keys()),
            "a branch came or went",
        );
        self.check_nothing_lost(before, &after);
        self.check_remote(before, &after);
        for (at, node) in self.nodes.iter().enumerate() {
            self.check_branch(at, node, how, ran, before, &after);
        }
    }

    fn check_nothing_lost(&self, before: &Seen, after: &Seen) {
        let landed = self.own_files("origin/main");
        for (name, tip) in &before.local {
            let now = self.own_files(&after.local[name]);
            let lost: Vec<_> = self
                .own_files(tip)
                .into_iter()
                .filter(|file| !now.contains(file) && !landed.contains(file))
                .collect();
            self.check(lost.is_empty(), &format!("{name} lost {lost:?}"));
        }
    }

    fn check_remote(&self, before: &Seen, after: &Seen) {
        let remote = &self.fixture.remote;
        self.check(
            after.remote.keys().eq(before.remote.keys()),
            "a remote branch came or went",
        );
        for (name, tip) in &before.remote {
            let had: BTreeSet<String> = self.subjects(remote, tip, None).into_iter().collect();
            let has: BTreeSet<String> = self
                .subjects(remote, &after.remote[name], None)
                .into_iter()
                .collect();
            let gone: Vec<_> = had
                .difference(&has)
                .filter(|s| s.starts_with('t'))
                .collect();
            self.check(gone.is_empty(), &format!("{name} lost {gone:?} of others"));
            // What `main` has comes with it, wherever else it was taken off.
            let landed: BTreeSet<String> =
                self.subjects(remote, "main", None).into_iter().collect();
            let back: Vec<_> = has
                .difference(&had)
                .filter(|s| self.removed.contains(*s) && !landed.contains(*s))
                .collect();
            self.check(back.is_empty(), &format!("{name} got {back:?} back"));
        }
        self.check(after.remote["main"] == before.remote["main"], "main moved");
    }

    fn check_branch(
        &self,
        at: usize,
        node: &Node,
        how: How,
        ran: &Ran,
        before: &Seen,
        after: &Seen,
    ) {
        let name = node.name.as_str();
        let unmoved = before.local[name] == after.local[name];
        let pushed = before.remote.get(name) != after.remote.get(name);
        let Some(said) = ran.branches.iter().position(|b| b.name == name) else {
            let left = ran.left_alone.iter().any(|one| one.name == name);
            self.check(left, &format!("{name} is not spoken of"));
            self.check(
                unmoved && !pushed,
                &format!("{name} was left out, and moved"),
            );
            return;
        };
        let (order, said) = (said, &ran.branches[said]);
        self.check(!node.theirs, &format!("{name} is of somebody else"));
        self.check(how.push || !pushed, &format!("{name} was pushed"));
        if said.skip.is_some() || !matches!(said.outcome, Some(Outcome::Done { .. })) {
            self.check(
                unmoved && !pushed,
                &format!("{name} was not done, and moved"),
            );
            return;
        }
        // Its parent, as long as it is still built on it.
        let parent = node
            .parent
            .filter(|&p| p != at)
            .map(|p| &self.nodes[p])
            .filter(|p| !p.squashed && said.steps.contains(&p.name));
        if let Some(parent) = parent
            && let Some(below) = ran.branches.iter().position(|b| b.name == parent.name)
        {
            self.check(below < order, &format!("{name} before {}", parent.name));
            self.check(
                ran.branches[below].skip.is_none(),
                &format!("{name} is built on {}, which was skipped", parent.name),
            );
        }
        // A rebase replays onto the base what an update before has brought.
        let skip = how.rebase.map_or(0, |_| said.steps.len().saturating_sub(1));
        for base in said.steps.iter().skip(skip) {
            let base = if after.local.contains_key(base) {
                after.local[base].clone()
            } else {
                // What the fetch of the run has.
                self.fixture.git(&["rev-parse", base])
            };
            self.check(
                self.contains(&after.local[name], &base),
                &format!("{name} is without a base of it"),
            );
        }
        let subjects = self.subjects(&self.fixture.work, name, Some("origin/main"));
        // A merge of a parent that was rewritten has the old commits and the new ones.
        if how.rebase.is_some() && !said.steps.is_empty() {
            self.check_replayed(name, &subjects);
        }
        if matches!(
            said.outcome,
            Some(Outcome::Done {
                pushed: Pushed::Done,
                ..
            })
        ) {
            self.check(
                after.remote.get(name) == Some(&after.local[name]),
                &format!("{name} is not on the remote"),
            );
        }
    }

    /// A rebase does not replay what a squashed branch below has brought.
    fn check_replayed(&self, name: &str, subjects: &[String]) {
        let once: BTreeSet<&String> = subjects.iter().collect();
        self.check(
            once.len() == subjects.len(),
            &format!("{name} has something twice: {subjects:?}"),
        );
        let landed = self.own_files("origin/main");
        let again: Vec<_> = subjects
            .iter()
            .filter(|s| s.starts_with('c') && landed.contains(&s.replace('c', "f")))
            .collect();
        self.check(again.is_empty(), &format!("{name} replayed {again:?}"));
    }

    /// A dry run, the run, and one more that finds nothing to do.
    fn round(&mut self) {
        for _ in 0..STEPS {
            self.step();
        }
        let how = self.how();
        let stop_at = (self.random.below(3) == 0).then(|| 1 + self.random.below(12));
        self.log
            .push(format!("catchup --all {how:?}, stopped at {stop_at:?}"));
        let before = self.look();
        let planned = self.run(how, true, None);
        let unchanged = self.look();
        self.check(
            unchanged.local == before.local && unchanged.files == before.files,
            "the dry run changed something",
        );
        let mut ran = self.run(how, false, stop_at);
        self.log.push(format!("{:?}", ran.branches));
        self.check_run(how, &ran, &before);
        if ran.stopped {
            *self.seen.entry("stopped").or_default() += 1;
            let before = self.look();
            ran = self.run(how, false, None);
            self.log.push(format!("again: {:?}", ran.branches));
            self.check_run(how, &ran, &before);
        } else if how.rebase.is_none() {
            self.check_same(&planned, &ran);
        }
        self.count(&ran);
        let before = self.look();
        let second = self.run(how, false, None);
        self.log.push(format!("second: {:?}", second.branches));
        let after = self.look();
        // What was in doubt can be clear once a branch below it has been pushed, and so can
        // what is built on it.
        let doubted: BTreeSet<&str> = ran
            .branches
            .iter()
            .filter(|b| matches!(b.skip, Some(Skip::Ambiguous | Skip::BuiltOn(_))))
            .map(|b| b.name.as_str())
            .collect();
        for (name, tip) in &before.local {
            let same =
                after.local[name] == *tip && after.remote.get(name) == before.remote.get(name);
            let may = how.push && doubted.contains(name.as_str());
            self.check(same || may, &format!("a second run changed {name}"));
        }
    }

    /// For a merge the dry run says what the run does.
    fn check_same(&self, planned: &Ran, ran: &Ran) {
        let said = |ran: &Ran| -> Vec<(String, bool, Vec<String>)> {
            ran.branches
                .iter()
                .map(|b| (b.name.clone(), b.skip.is_some(), b.steps.clone()))
                .collect()
        };
        self.check(
            said(planned) == said(ran) && planned.left_alone == ran.left_alone,
            &format!("the dry run said {:?}", planned.branches),
        );
    }

    fn count(&mut self, ran: &Ran) {
        for branch in &ran.branches {
            let end = match (&branch.skip, &branch.outcome) {
                (Some(Skip::BuiltOn(_)), _) => "built on skipped",
                (Some(Skip::Conflict { .. }), _) => "conflict",
                (Some(Skip::Changed { .. }), _) => "changed",
                (Some(Skip::Locked(_)), _) => "locked",
                (Some(Skip::Missing(_)), _) => "missing",
                (Some(Skip::Removed { .. }), _) => "removed",
                (Some(Skip::Ambiguous), _) => "ambiguous",
                (Some(_), _) => "other skip",
                (None, Some(Outcome::Done { pushed, .. })) => match pushed {
                    Pushed::Done => "pushed",
                    _ if matches!(branch.push, Push::Held { .. }) => "held",
                    _ => "done",
                },
                (None, _) => "failed",
            };
            *self.seen.entry(end).or_default() += 1;
        }
        for one in &ran.left_alone {
            let end = match one.why {
                Excluded::Finished => "finished",
                Excluded::Others => "others",
                _ => continue,
            };
            *self.seen.entry(end).or_default() += 1;
        }
    }
}

#[test]
fn random_stacks_lose_nothing_and_move_only_what_they_may() {
    let threads: Vec<_> = (0..THREADS)
        .map(|thread| {
            std::thread::spawn(move || {
                let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
                for seed in (thread..HISTORIES).step_by(usize::try_from(THREADS).expect("threads"))
                {
                    eprintln!("seed {seed}");
                    let mut history = History::new(seed);
                    for _ in 0..ROUNDS {
                        history.round();
                    }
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
        "done",
        "built on skipped",
        "conflict",
        "changed",
        "finished",
        "others",
        "stopped",
    ] {
        assert!(seen.contains_key(end), "no run ended as {end}: {seen:?}");
    }
}
