#![allow(clippy::disallowed_methods)]

//! Which repos count as active, and a look at one of them.

mod common;

use common::{add_worktree, git_in, git_out};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use workpot_core::services::active_projects::{ActiveProject, Look};
use workpot_core::{AppState, RepoRecord};

struct Env {
    dir: TempDir,
    state: AppState,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("config.toml"), "").expect("config");
        let state =
            AppState::open_with_paths(dir.path().join("config.toml"), dir.path().join("w.db"))
                .expect("state");
        Self { dir, state }
    }

    /// In the catalog, with one commit of the file `file` on `main`.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::create_dir(&path).expect("mkdir");
        git_in(&path, &["init", "-q", "-b", "main"]);
        fs::write(path.join("file"), "text").expect("write");
        git_in(&path, &["add", "file"]);
        git_in(&path, &["commit", "-q", "-m", "first"]);
        self.add(&path)
    }

    fn worktree(&self, repo: &Path, branch: &str) -> PathBuf {
        let path = self.dir.path().join(branch);
        add_worktree(repo, &path, branch);
        self.add(&path)
    }

    fn add(&self, path: &Path) -> PathBuf {
        self.state.register_manual(path).expect("add").path
    }

    fn opened_days_ago(&self, path: &Path, days: i64) {
        self.state
            .db()
            .with_write(|conn| {
                conn.execute(
                    "UPDATE locations SET last_opened_at = strftime('%s', 'now') - ?2 WHERE path = ?1",
                    rusqlite::params![path.display().to_string(), days * 24 * 60 * 60],
                )?;
                Ok(())
            })
            .expect("opened");
    }

    fn active(&self) -> Vec<Vec<PathBuf>> {
        let projects = self.state.active_projects().expect("active");
        projects.into_iter().map(|p| p.locations).collect()
    }

    /// The project of this repo, active or not.
    fn project(&self, repo: &Path) -> ActiveProject {
        self.state.set_pin(&text(repo), true).expect("pin");
        let projects = self.state.active_projects().expect("active");
        let found = projects
            .into_iter()
            .find(|project| project.locations.iter().any(|path| path == repo));
        found.expect("active project")
    }

    fn record(&self, path: &Path) -> RepoRecord {
        let repos = self.state.list_repos().expect("list");
        let found = repos.into_iter().find(|repo| repo.path == path);
        found.expect("in the catalog")
    }

    fn look_and_save(&self, project: &ActiveProject, look: &Look) {
        self.state
            .save_snapshot(project.look(look))
            .expect("save snapshot");
    }

    fn branches(&self, path: &Path) -> Vec<String> {
        let branches = self.state.list_branches(&text(path)).expect("branches");
        branches.into_iter().map(|branch| branch.name).collect()
    }

    fn stored(&self, table: &str, column: &str) -> Vec<String> {
        self.state
            .db()
            .with_read(|conn| {
                let sql = format!("SELECT {column} FROM {table} ORDER BY {column}");
                let mut statement = conn.prepare(&sql)?;
                let rows = statement.query_map([], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .expect("stored")
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

fn head(repo: &Path) -> Option<String> {
    Some(git_out(repo, &["rev-parse", "HEAD"]))
}

fn commit(repo: &Path) {
    git_in(repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
}

#[test]
fn pinned_repos_come_first_then_the_last_opened_and_old_ones_not_at_all() {
    let env = Env::new();
    let names = ["pinned", "yesterday", "today", "limit", "old", "never"];
    let [pinned, yesterday, today, limit, old, _never] = names.map(|name| env.repo(name));
    env.state.set_pin(&text(&pinned), true).expect("pin");
    for (repo, days) in [(&yesterday, 1), (&today, 0), (&limit, 13), (&old, 15)] {
        env.opened_days_ago(repo, days);
    }

    let expected = [&pinned, &today, &yesterday, &limit].map(|repo| vec![repo.clone()]);
    assert_eq!(env.active(), expected);

    env.state.config_mut().expect("config").service.active_days = 0;
    assert_eq!(env.active(), [[pinned]], "only pinned ones");
}

#[test]
fn worktrees_are_one_project_and_hidden_repos_none() {
    let env = Env::new();
    let main = env.repo("main");
    let topic = env.worktree(&main, "topic");
    let hidden = env.repo("hidden");
    env.opened_days_ago(&topic, 1);
    env.state.set_pin(&text(&hidden), true).expect("pin");
    env.state.remove_repo(&hidden).expect("remove");

    assert_eq!(env.active(), [[main, topic]]);
}

#[test]
fn a_look_finds_commits_edits_branches_and_worktrees() {
    let env = Env::new();
    let main = env.repo("main");
    let project = env.project(&main);
    env.look_and_save(&project, &Look::EVERYTHING);
    assert_eq!(env.record(&main).head_commit, head(&main));
    assert_eq!(env.record(&main).is_dirty, Some(false));

    commit(&main);
    fs::write(main.join("file"), "edited").expect("write");
    git_in(&main, &["branch", "other"]);
    let linked = env.dir.path().join("linked");
    add_worktree(&main, &linked, "linked");

    env.look_and_save(&project, &Look::STATES);
    assert_eq!(env.record(&main).head_commit, head(&main));
    assert_eq!(env.record(&main).is_dirty, Some(true));
    assert_eq!(env.stored("branches", "name"), ["main"]);

    env.look_and_save(&project, &Look::EVERYTHING);
    assert_eq!(env.stored("branches", "name"), ["linked", "main", "other"]);
    let linked = linked.canonicalize().expect("canonical path");
    assert_eq!(
        env.stored("worktrees", "path"),
        [text(&linked), text(&main)]
    );
}

#[test]
fn a_look_at_one_worktree_leaves_the_others_alone() {
    let env = Env::new();
    let main = env.repo("main");
    let topic = env.worktree(&main, "topic");
    let project = env.project(&main);
    env.look_and_save(&project, &Look::EVERYTHING);
    let before = env.record(&main);
    commit(&main);
    commit(&topic);

    let git_dir = main.join(".git/worktrees/topic");
    env.look_and_save(&project, &Look::at(git_dir, false));

    assert_eq!(env.record(&topic).head_commit, head(&topic));
    assert_eq!(env.record(&main).head_commit, before.head_commit);

    let both = Look::at(main.join(".git"), false).and(Look::at("/elsewhere".into(), false));
    env.look_and_save(&project, &both);
    assert_eq!(env.record(&main).head_commit, head(&main));
}

#[test]
fn two_looks_together_cover_both() {
    let one = Look::at("/one".into(), false);
    let two = Look::at("/two".into(), true);

    let both = one.clone().and(two);
    assert_eq!(
        both,
        Look {
            only: Some(["/one".into(), "/two".into()].into()),
            graph: true
        }
    );
    assert_eq!(both.and(Look::STATES), Look::EVERYTHING);
    assert_eq!(one.and(Look::STATES), Look::STATES);
}

/// Git and libgit2 both like to store in the index that a touched file has not changed. For that
/// they lock it, and a command that the user runs at the same moment fails.
#[test]
fn a_look_writes_nothing_into_the_repo() {
    let env = Env::new();
    let main = env.repo("main");
    let topic = env.worktree(&main, "topic");
    let project = env.project(&main);
    for repo in [&main, &topic] {
        // Same content, other time.
        fs::remove_file(repo.join("file")).expect("remove");
        fs::write(repo.join("file"), "text").expect("write");
    }
    let git_dir = main.join(".git");
    let folders = [git_dir.clone(), git_dir.join("worktrees/topic")];
    let look = || {
        folders.clone().map(|folder| {
            let index = fs::metadata(folder.join("index")).expect("index");
            // A lock would come and go in the folder, which changes its time.
            let folder_time = fs::metadata(&folder).expect("folder");
            let time = |m: &fs::Metadata| (m.mtime(), m.mtime_nsec());
            let bytes = fs::read(folder.join("index")).expect("index");
            (index.ino(), time(&index), time(&folder_time), bytes)
        })
    };
    let before = look();

    env.look_and_save(&project, &Look::EVERYTHING);
    assert!(look() == before, "libgit2 has written");
    assert_eq!(env.record(&main).is_dirty, Some(false));

    for repo in [&main, &topic] {
        assert_eq!(git_out(repo, &["status", "--porcelain"]), "");
    }
    assert!(look() == before, "git has written");
}

#[test]
fn repo_that_is_gone_or_broken_keeps_what_is_known() {
    let env = Env::new();
    let (gone, broken) = (env.repo("gone"), env.repo("broken"));
    let projects = [&gone, &broken].map(|repo| env.project(repo));
    for project in &projects {
        env.look_and_save(project, &Look::EVERYTHING);
    }
    let before = [&gone, &broken].map(|repo| env.record(repo).head_commit);
    let branches = env.stored("branches", "name");

    fs::remove_dir_all(&gone).expect("delete");
    fs::remove_file(broken.join(".git/HEAD")).expect("break");
    for project in &projects {
        env.look_and_save(project, &Look::EVERYTHING);
    }

    let after = [&gone, &broken].map(|repo| env.record(repo));
    assert_eq!(after.clone().map(|repo| repo.head_commit), before);
    assert_eq!(after[0].git_state_error, None);
    assert!(after[1].git_state_error.is_some());
    assert_eq!(env.stored("branches", "name"), branches);
}

#[test]
fn repo_that_left_the_catalog_during_the_look_does_not_come_back() {
    let env = Env::new();
    let main = env.repo("main");
    let project = env.project(&main);
    let snapshot = project.look(&Look::EVERYTHING);
    env.state.remove_repo(&main).expect("remove");
    let branches = env.stored("branches", "name");

    env.state.save_snapshot(snapshot).expect("save");

    assert_eq!(env.state.list_repos().expect("list"), []);
    assert_eq!(env.stored("branches", "name"), branches);
}

#[test]
fn branches_of_the_catalog_follow_a_look() {
    let env = Env::new();
    let main = env.repo("main");
    let project = env.project(&main);
    env.look_and_save(&project, &Look::EVERYTHING);
    git_in(&main, &["switch", "-q", "-c", "topic"]);
    git_in(&main, &["branch", "-q", "-D", "main"]);

    env.look_and_save(&project, &Look::at(main.join(".git"), true));

    assert_eq!(env.branches(&main), ["topic"]);
    assert_eq!(env.record(&main).branch.as_deref(), Some("topic"));
}
