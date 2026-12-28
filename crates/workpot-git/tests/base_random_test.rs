//! Random histories from a fixed seed, checked against a model that knows what each branch was
//! created from and what was merged into it. An answer without a doubt must name the true bases,
//! in an order that fits them, and git itself must agree on what merging them gives.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use workpot_git::base::{Answer, Finder, Graph};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;

const HISTORIES: u64 = 24;
const STEPS: u64 = 22;
const BRANCHES: usize = 5;
const THREADS: u64 = 6;
const RELEASE: &str = "release/1";

/// A xorshift generator: the same histories on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[usize::try_from(self.below(from.len() as u64)).expect("index")]
    }
}

#[derive(Default, Clone)]
struct Branch {
    /// What it was created from. `None` for a target.
    source: String,
    joined: Vec<String>,
    /// A commit was made on it.
    committed: bool,
}

struct History {
    fixture: Fixture,
    random: Random,
    branches: BTreeMap<String, Branch>,
    commits: u32,
    log: Vec<String>,
    fast_forwarded: bool,
    /// Asked of git once, after the last step.
    known_finished: RefCell<BTreeMap<String, bool>>,
}

fn is_target(name: &str) -> bool {
    name == "main" || name == RELEASE
}

fn short(name: &str) -> &str {
    name.strip_prefix("origin/").unwrap_or(name)
}

fn names(graph: &Graph) -> BTreeSet<String> {
    graph
        .bases
        .iter()
        .map(|b| short(&b.name).to_string())
        .collect()
}

fn revision(name: &str) -> String {
    if is_target(name) {
        format!("origin/{name}")
    } else {
        name.to_string()
    }
}

impl History {
    fn new(seed: u64) -> Self {
        let history = Self {
            fixture: fixture(),
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            branches: BTreeMap::new(),
            commits: 0,
            log: Vec::new(),
            fast_forwarded: false,
            known_finished: RefCell::default(),
        };
        history
            .fixture
            .git(&["push", "-q", "origin", "main:release/1"]);
        history
            .fixture
            .git(&["branch", "-q", "release/1", "origin/release/1"]);
        history
    }

    fn git(&mut self, args: &[&str]) -> String {
        self.log.push(args.join(" "));
        self.fixture.git(args)
    }

    /// A commit with a file and an author date of its own, so that nothing ever conflicts and no
    /// commit passes for another.
    fn commit(&mut self) {
        self.commits += 1;
        let file = format!("f{}", self.commits);
        std::fs::write(self.fixture.work.join(&file), &file).expect("write");
        self.git(&["add", "--", &file]);
        let date = format!("--date=@{} +0000", 1_000_000 + self.commits);
        self.git(&["commit", "-q", &date, "-m", &file]);
    }

    fn switch(&mut self, name: &str) {
        self.git(&["switch", "-q", name]);
    }

    fn names(&self) -> Vec<String> {
        self.branches.keys().cloned().collect()
    }

    fn step(&mut self) {
        let names = self.names();
        let act = self.random.below(100);
        if names.len() < 2 || (act < 22 && names.len() < BRANCHES) {
            return self.create();
        }
        let name = self.random.pick(&names).clone();
        match act {
            0..50 => self.work_on(&name),
            50..75 => self.merge_into(&name),
            75..82 => self.advance_target(),
            82..89 => self.land(&name),
            89..95 => self.amend(&name),
            _ => self.rebase(&name),
        }
    }

    fn create(&mut self) {
        let mut from = self.names();
        from.extend(["main", "main", RELEASE].map(str::to_string));
        let source = self.random.pick(&from).clone();
        let name = format!("b{}", self.branches.len());
        self.git(&[
            "switch",
            "-q",
            "--no-track",
            "-c",
            &name,
            &revision(&source),
        ]);
        let branch = Branch {
            source,
            ..Branch::default()
        };
        self.branches.insert(name, branch);
        if self.random.below(5) > 0 {
            self.work_on(&format!("b{}", self.branches.len() - 1));
        }
    }

    fn work_on(&mut self, name: &str) {
        self.switch(name);
        self.commit();
        self.branches.get_mut(name).expect("branch").committed = true;
    }

    fn merge_into(&mut self, name: &str) {
        let mut others = self.names();
        others.retain(|other| other != name);
        others.extend(["main", RELEASE].map(str::to_string));
        let other = self.random.pick(&others).clone();
        self.switch(name);
        let before = self.fixture.git(&["rev-parse", "HEAD"]);
        let fast = self.random.below(4) == 0;
        let how = if fast { "--ff" } else { "--no-ff" };
        self.git(&["merge", "-q", "--no-edit", how, &revision(&other)]);
        let after = self.fixture.git(&["rev-parse", "HEAD"]);
        if before == after {
            return;
        }
        let made = self
            .fixture
            .git(&["rev-parse", "HEAD^@"])
            .starts_with(&before);
        self.fast_forwarded |= !made;
        let branch = self.branches.get_mut(name).expect("branch");
        branch.committed |= made;
        branch.joined.push(other);
    }

    fn advance_target(&mut self) {
        let target = *self.random.pick(&["main", RELEASE]);
        self.switch(target);
        self.commit();
        self.git(&["push", "-q", "origin", target]);
    }

    /// The work of `name` lands on `main` as one commit.
    fn land(&mut self, name: &str) {
        self.switch("main");
        self.git(&["merge", "-q", "--squash", name]);
        if self.fixture.git(&["status", "--porcelain"]).is_empty() {
            return;
        }
        self.git(&["commit", "-q", "-m", "squashed"]);
        self.git(&["push", "-q", "origin", "main"]);
    }

    fn own_commit_at_tip(&mut self, name: &str) -> bool {
        self.switch(name);
        let unlanded = self
            .fixture
            .git(&["rev-list", "-1", "HEAD", "--not", "--remotes"]);
        self.branches[name].committed && !unlanded.is_empty()
    }

    fn amend(&mut self, name: &str) {
        let parent_count = |history: &Self| {
            history
                .fixture
                .git(&["rev-parse", "HEAD^@"])
                .lines()
                .count()
        };
        if self.own_commit_at_tip(name) && parent_count(self) == 1 {
            self.commits += 1;
            let message = format!("again {}", self.commits);
            self.git(&["commit", "-q", "--amend", "-m", &message]);
        }
    }

    /// Only a branch that was created from `main` and has merged nothing: a rebase would drop its
    /// merges.
    fn rebase(&mut self, name: &str) {
        let branch = &self.branches[name];
        if branch.source != "main" || !branch.joined.is_empty() || !self.own_commit_at_tip(name) {
            return;
        }
        self.git(&["rebase", "-q", "origin/main"]);
    }

    fn files(&self, revision: &str) -> BTreeSet<String> {
        self.fixture
            .git(&["ls-tree", "-r", "--name-only", revision])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// As `leftovers` finds it. A branch whose tree is that of its merge base with a target, such
    /// as work and its revert or work that landed before the target was merged, is not finished.
    fn finished(&self, name: &str) -> bool {
        if let Some(known) = self.known_finished.borrow().get(name) {
            return *known;
        }
        let unlanded = self
            .fixture
            .git(&["rev-list", "-1", name, "--not", "--remotes"]);
        let finished = if unlanded.is_empty() {
            self.branches[name].committed
        } else {
            let files = self.files(name);
            ["origin/main", "origin/release/1"].iter().any(|target| {
                let base = self.fixture.git(&["merge-base", target, name]);
                files.is_subset(&self.files(target)) && files != self.files(&base)
            })
        };
        self.known_finished
            .borrow_mut()
            .insert(name.to_string(), finished);
        finished
    }

    fn made_from(&self, name: &str, of: &str) -> bool {
        let source = self.branches.get(name).map(|b| b.source.as_str());
        source.is_some_and(|source| source == of || self.made_from(source, of))
    }

    /// The true bases of `name`, without those in `path`.
    fn truth(&self, name: &str, path: &mut Vec<String>) -> BTreeSet<String> {
        let mut bases = BTreeSet::new();
        let Some(branch) = self.branches.get(name) else {
            return bases;
        };
        let source = std::iter::once((&branch.source, false));
        for (base, joined) in source.chain(branch.joined.iter().map(|j| (j, true))) {
            if path.contains(base) {
                continue;
            }
            if is_target(base) {
                bases.insert(base.clone());
            } else if self.finished(base) {
                path.push(base.clone());
                bases.extend(self.truth(base, path));
                path.pop();
            } else if !(joined && *base != branch.source && self.made_from(base, name)) {
                bases.insert(base.clone());
            }
        }
        bases
    }

    /// What is below `name`, for R: R ends the way down.
    fn below(&self, name: &str, r: &str) -> BTreeSet<String> {
        let mut below = BTreeSet::new();
        let mut queue = vec![name.to_string()];
        while let Some(branch) = queue.pop() {
            let next = if branch == RELEASE {
                BTreeSet::from(["main".to_string()])
            } else {
                self.truth(&branch, &mut vec![branch.clone()])
            };
            for lower in next {
                if below.insert(lower.clone()) && lower != r {
                    queue.push(lower);
                }
            }
        }
        below
    }

    fn report(&self, seed: u64, name: &str, wrong: &str) -> String {
        format!("seed {seed}, {name}: {wrong}\n  {}", self.log.join("\n  "))
    }

    /// What is wrong with an answer that has no doubt.
    fn wrong(&self, r: &str, graph: &Graph) -> Option<String> {
        let truth = self.truth(r, &mut vec![r.to_string()]);
        let names: Vec<&str> = graph.bases.iter().map(|b| short(&b.name)).collect();
        if names
            .iter()
            .map(ToString::to_string)
            .collect::<BTreeSet<_>>()
            != truth
        {
            return Some(format!("bases {names:?}, true {truth:?}"));
        }
        let below: Vec<BTreeSet<String>> = names.iter().map(|n| self.below(n, r)).collect();
        for (at, name) in names.iter().enumerate() {
            if below[at].contains(r) {
                return Some(format!("{name} and {r} are each other's base"));
            }
            if let Some(later) = names[at + 1..]
                .iter()
                .find(|later| below[at].contains(**later))
            {
                return Some(format!("{later} is below {name} and comes after it"));
            }
            let top = !below
                .iter()
                .enumerate()
                .any(|(other, b)| other != at && b.contains(*name));
            if graph.bases[at].top != top {
                return Some(format!("{name}: top is {}", graph.bases[at].top));
            }
        }
        None
    }

    /// Whether the commits alone, without a reflog, can say that `name` has the base `missed`:
    /// the two share a commit on their first-parent chains, and `missed` does not hold all of
    /// `name`, as after a merge of `name` into it.
    fn commits_show(&self, name: &str, missed: &str) -> bool {
        let base = revision(missed);
        let chain = |of: &str| -> BTreeSet<String> {
            let targets = ["origin/main", "origin/release/1"];
            let mut args = vec!["rev-list", "--first-parent", of, "--not"];
            args.extend(targets);
            self.fixture
                .git(&args)
                .lines()
                .map(str::to_string)
                .collect()
        };
        let holds = self
            .fixture
            .git(&["rev-list", "--count", &format!("{base}..{name}")]);
        holds != "0" && !chain(name).is_disjoint(&chain(&base))
    }

    /// Merging the top bases in their order, on a copy, gives all of them and nothing else.
    fn prove_merge(&self, r: &str, graph: &Graph) {
        let copy = self.fixture.dir.path().join("proof");
        let _ = std::fs::remove_dir_all(&copy);
        let copied = Command::new("cp")
            .arg("-R")
            .arg(&self.fixture.work)
            .arg(&copy)
            .status()
            .expect("cp");
        assert!(copied.success());
        let git = |args: &[&str]| self.fixture.git_in(&copy, args);
        git(&["switch", "-q", "--detach", r]);
        for base in graph.top() {
            git(&["merge", "-q", "--no-edit", &base.refname]);
        }
        let new: BTreeSet<String> = git(&["rev-list", "--no-merges", "HEAD", "--not", r])
            .lines()
            .map(str::to_string)
            .collect();
        let mut args = vec!["rev-list", "--no-merges"];
        args.extend(graph.top().map(|base| base.refname.as_str()));
        args.extend(["--not", r]);
        let wanted: BTreeSet<String> = git(&args).lines().map(str::to_string).collect();
        assert_eq!(new, wanted, "merged into {r}: {graph:#?}");
        for base in &graph.bases {
            for behind in &base.behind {
                let lower = named(graph, &behind.name);
                let range = format!("{}..{}", base.refname, lower.refname);
                let count = self.fixture.git(&["rev-list", "--count", &range]);
                assert_eq!(count, behind.commits.to_string(), "{r}: {graph:#?}");
            }
        }
    }
}

#[derive(Default)]
struct Tally {
    histories: u64,
    answers: u64,
    sure: u64,
    bases: u64,
    proven: u64,
    unreflogged: u64,
    unreflogged_sure: u64,
    /// Without the reflogs, where the commits cannot tell: a true base is absent, or a base is
    /// there that is not one.
    misses: u64,
    extras: u64,
    wrong: Vec<String>,
}

impl Tally {
    fn add(&mut self, other: Self) {
        self.histories += other.histories;
        self.answers += other.answers;
        self.sure += other.sure;
        self.bases += other.bases;
        self.proven += other.proven;
        self.unreflogged += other.unreflogged;
        self.unreflogged_sure += other.unreflogged_sure;
        self.misses += other.misses;
        self.extras += other.extras;
        self.wrong.extend(other.wrong);
    }
}

/// The answers for every branch of the model, from one finder.
fn answers(history: &History) -> Vec<(String, Graph)> {
    let repo = Repo::discover(&history.fixture.work).expect("repo");
    let branches = Branches::read(&repo, &[]).expect("branches");
    let mut finder = Finder::new(&repo, &branches).expect("finder");
    history
        .names()
        .into_iter()
        .map(|name| {
            let found = finder.find(&name, &[]).expect("find");
            assert!(found.unjudged.is_empty(), "{:?}", found.unjudged);
            let Answer::Bases(graph) = found.answer else {
                panic!("{name}: protected");
            };
            (name, graph)
        })
        .collect()
}

fn run(seed: u64) -> Tally {
    let mut history = History::new(seed);
    for _ in 0..STEPS {
        history.step();
    }
    history.switch("main");
    let mut tally = Tally {
        histories: 1,
        ..Tally::default()
    };
    let mut proven = false;
    for (name, graph) in answers(&history) {
        tally.answers += 1;
        // One finder for all answers as a new one does.
        if name == "b1" {
            let alone = format!("{:?}", self::graph(&history.fixture, &name));
            assert_eq!(format!("{graph:?}"), alone, "seed {seed}, {name}");
        }
        if graph.must_skip() {
            continue;
        }
        tally.sure += 1;
        tally.bases += graph.bases.len() as u64;
        if let Some(wrong) = history.wrong(&name, &graph) {
            tally.wrong.push(history.report(seed, &name, &wrong));
        } else if !proven && graph.bases.len() > 1 {
            history.prove_merge(&name, &graph);
            tally.proven += 1;
            proven = true;
        }
    }
    // Without the reflogs, nothing says what a fast-forward brought.
    if !history.fast_forwarded {
        forget_reflogs(&history.fixture);
        check_without_reflogs(&history, seed, &mut tally);
    }
    tally
}

/// The commits alone may not tell, but what they do show is not missed.
fn check_without_reflogs(history: &History, seed: u64, tally: &mut Tally) {
    for (name, graph) in answers(history) {
        tally.unreflogged += 1;
        if graph.must_skip() {
            continue;
        }
        tally.unreflogged_sure += 1;
        let truth = history.truth(&name, &mut vec![name.clone()]);
        let names = names(&graph);
        for missed in truth.difference(&names) {
            tally.misses += 1;
            if history.commits_show(&name, missed) {
                let wrong = format!("misses {missed}");
                tally.wrong.push(history.report(seed, &name, &wrong));
            }
        }
        // A target, when the source cannot be seen, and a part that was merged back.
        for extra in names.difference(&truth) {
            tally.extras += 1;
            if !is_target(extra) && !history.made_from(extra, &name) {
                let wrong = format!("adds {extra}");
                tally.wrong.push(history.report(seed, &name, &wrong));
            }
        }
    }
}

#[test]
fn random_histories_give_the_true_bases_or_a_doubt() {
    let threads: Vec<_> = (0..THREADS)
        .map(|thread| {
            std::thread::spawn(move || {
                let mut tally = Tally::default();
                for seed in (thread..HISTORIES).step_by(usize::try_from(THREADS).expect("few")) {
                    tally.add(run(seed + 1));
                }
                tally
            })
        })
        .collect();
    let mut tally = Tally::default();
    for thread in threads {
        tally.add(thread.join().expect("thread"));
    }
    println!(
        "{} histories, {} answers, {} sure with {} bases, {} merges proven; without reflogs {} \
         answers, {} sure, {} bases missed and {} added that no commit can tell; {} wrong",
        tally.histories,
        tally.answers,
        tally.sure,
        tally.bases,
        tally.proven,
        tally.unreflogged,
        tally.unreflogged_sure,
        tally.misses,
        tally.extras,
        tally.wrong.len(),
    );
    for wrong in tally.wrong.iter().take(4) {
        println!("WRONG {wrong}");
    }
    assert!(tally.wrong.is_empty(), "{} wrong", tally.wrong.len());
    // Enough of them are answered for the check to mean something.
    assert!(tally.sure * 2 > tally.answers, "{} sure", tally.sure);
}
