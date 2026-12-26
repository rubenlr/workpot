#![allow(clippy::disallowed_methods)]

//! Which hosts can be asked for merge requests: what `gh` and `glab` say about logins, and that
//! finding out contacts no host.

mod mr_data;

use mr_data::project;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, ErrorKind};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use workpot_core::domain::config::{RemoteHost, RemoteProvider};
use workpot_core::infra::remote_provider::{CommandOutput, CommandRunner, GhGlabProvider, Wanted};
use workpot_core::services::mr_hosts::HostLogin;
use workpot_core::{AppState, WorkpotError};

const TOKEN: &str = "secret-token-1";

/// `gh` and `glab` with this configuration. Any command but reading it is an error of the test.
#[derive(Clone, Default)]
struct Clis(Arc<Mutex<World>>);

#[derive(Default)]
struct World {
    /// By program, host and key.
    stored: BTreeMap<(&'static str, String, &'static str), &'static str>,
    variables: BTreeMap<&'static str, &'static str>,
    missing: BTreeSet<&'static str>,
    is_broken: bool,
    calls: Vec<String>,
}

impl Clis {
    fn change(&self, change: impl FnOnce(&mut World)) {
        change(&mut self.0.lock().expect("world"));
    }

    fn store(&self, program: &'static str, host: &str, key: &'static str, value: &'static str) {
        let key = (program, host.to_string(), key);
        self.change(|world| {
            world.stored.insert(key, value);
        });
    }

    fn set(&self, variable: &'static str, value: &'static str) {
        self.change(|world| {
            world.variables.insert(variable, value);
        });
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().expect("world").calls)
    }
}

impl CommandRunner for Clis {
    fn run(&self, program: &str, args: &[String], _: Wanted<'_>) -> std::io::Result<CommandOutput> {
        let mut world = self.0.lock().expect("world");
        world.calls.push(format!("{program} {}", args.join(" ")));
        if world.missing.contains(program) {
            return Err(Error::from(ErrorKind::NotFound));
        }
        if world.is_broken {
            return Err(Error::from(ErrorKind::PermissionDenied));
        }
        let [config, get, key, flag, host] = args else {
            panic!("contacts a host: {program} {args:?}");
        };
        assert_eq!([config, get, flag], ["config", "get", "--host"]);
        let stored = world
            .stored
            .iter()
            .find(|((p, h, k), _)| p == &program && h == host && k == key)
            .map(|(_, value)| *value);
        // As the real `glab` does, for every host.
        let from_variable = (program == "glab" && key == "token")
            .then(|| world.variables.get("GITLAB_TOKEN").copied())
            .flatten();
        let value = from_variable.or(stored);
        Ok(CommandOutput {
            success: value.is_some(),
            stdout: format!("{}\n", value.unwrap_or_default()),
            stderr: String::new(),
        })
    }

    fn variable(&self, name: &str) -> Option<String> {
        let world = self.0.lock().expect("world");
        world.variables.get(name).map(|value| value.to_string())
    }
}

struct Scene {
    _directory: TempDir,
    state: AppState,
    clis: Clis,
}

impl Scene {
    fn new() -> Self {
        Self::with_config("")
    }

    fn with_config(config: &str) -> Self {
        let directory = tempfile::tempdir().expect("tempdir");
        let clis = Clis::default();
        let state = open(directory.path(), config, &clis);
        Self {
            _directory: directory,
            state,
            clis,
        }
    }

    fn login(&self, host: &str) -> HostLogin {
        self.state.find_login(host, &|| true).expect("login")
    }
}

fn open(directory: &Path, config: &str, clis: &Clis) -> AppState {
    let path = directory.join("config.toml");
    std::fs::write(&path, format!("fetch = \"\"\n{config}")).expect("config");
    AppState::open_with_paths(path, directory.join("workpot.db"))
        .expect("open")
        .with_remote_api(Arc::new(GhGlabProvider::with_runner(clis.clone())))
}

fn remote(provider: &str, host: &str) -> String {
    format!(
        "[[remotes]]\nname = \"platform\"\nprovider = \"{provider}\"\nhost = \"{host}\"\n\
         path = \"acme\"\nclone_root = \"/tmp/acme\"\n"
    )
}

fn gitlab(host: &str) -> HostLogin {
    found(RemoteProvider::Gitlab, host)
}

fn github(host: &str) -> HostLogin {
    found(RemoteProvider::Github, host)
}

fn found(provider: RemoteProvider, host: &str) -> HostLogin {
    HostLogin::Found(RemoteHost {
        provider,
        host: host.into(),
    })
}

#[test]
fn name_of_a_host_does_not_tell_what_it_is_but_a_login_does() {
    let scene = Scene::new();
    scene.clis.store("glab", "git.example.com", "token", TOKEN);
    scene.clis.store("gh", "code.example.com", "user", "me");

    assert_eq!(scene.login("git.example.com"), gitlab("git.example.com"));
    assert_eq!(scene.login("code.example.com"), github("code.example.com"));
}

#[test]
fn server_that_no_cli_knows_is_not_contacted() {
    let scene = Scene::new();
    scene.clis.store("glab", "git.example.com", "token", TOKEN);

    // The fake fails the test on anything but a look into the configuration.
    let login = scene.login("bitbucket.example.com");

    assert_eq!(login, HostLogin::Missing(None));
    assert_eq!(
        scene.clis.take_calls(),
        [
            "glab config get token --host bitbucket.example.com",
            "gh config get user --host bitbucket.example.com",
        ]
    );
}

#[test]
fn only_the_cli_of_a_known_host_is_asked() {
    let scene = Scene::with_config(&remote("gitlab", "Git.Example.com"));

    for (host, provider) in [
        ("github.com", RemoteProvider::Github),
        ("acme.ghe.com", RemoteProvider::Github),
        ("gitlab.com", RemoteProvider::Gitlab),
        ("git.example.com", RemoteProvider::Gitlab),
    ] {
        assert_eq!(scene.login(host), HostLogin::Missing(Some(provider)));
        let calls = scene.clis.take_calls();
        assert!(
            calls.iter().all(|call| call.starts_with(provider.cli())),
            "{calls:?}"
        );
    }
}

#[test]
fn login_of_glab_is_its_token_and_not_the_name_that_a_logout_leaves() {
    let scene = Scene::new();
    scene.clis.store("glab", "gitlab.com", "user", "me");
    assert_eq!(
        scene.login("gitlab.com"),
        HostLogin::Missing(Some(RemoteProvider::Gitlab))
    );

    scene.clis.store("glab", "gitlab.com", "token", TOKEN);
    assert_eq!(scene.login("gitlab.com"), gitlab("gitlab.com"));
}

#[test]
fn tokens_in_variables_count_for_public_hosts() {
    for (variable, host, expected) in [
        ("GH_TOKEN", "github.com", github("github.com")),
        ("GITHUB_TOKEN", "github.com", github("github.com")),
        ("GITLAB_TOKEN", "gitlab.com", gitlab("gitlab.com")),
    ] {
        let scene = Scene::new();
        scene.clis.set(variable, TOKEN);
        assert_eq!(scene.login(host), expected, "{variable}");
        // It must not be sent to some other server.
        let other = scene.login("bitbucket.example.com");
        assert_eq!(other, HostLogin::Missing(None), "{variable}");
    }
}

#[test]
fn token_in_a_variable_counts_for_another_host_only_when_that_is_named() {
    for (token, name, provider) in [
        ("GH_ENTERPRISE_TOKEN", "GH_HOST", "github"),
        ("GITHUB_ENTERPRISE_TOKEN", "GH_HOST", "github"),
        ("GITLAB_TOKEN", "GITLAB_HOST", "gitlab"),
        ("GITLAB_TOKEN", "GL_HOST", "gitlab"),
    ] {
        let host = "git.example.com";
        let scene = Scene::new();
        scene.clis.set(token, TOKEN);
        assert_eq!(scene.login(host), HostLogin::Missing(None), "{token}");

        for value in ["git.example.com", "https://Git.Example.com/api"] {
            scene.clis.set(name, value);
            let login = scene.login(host);
            assert!(matches!(login, HostLogin::Found(_)), "{name}={value}");
        }
        scene.clis.set(name, "elsewhere.example.com");
        assert_eq!(scene.login(host), HostLogin::Missing(None), "{name}");

        let scene = Scene::with_config(&remote(provider, host));
        scene.clis.set(token, TOKEN);
        assert!(matches!(scene.login(host), HostLogin::Found(_)), "{token}");
    }
}

#[test]
fn glab_token_in_a_variable_counts_for_a_host_that_glab_knows() {
    let scene = Scene::new();
    scene.clis.set("GITLAB_TOKEN", TOKEN);
    scene.clis.store("glab", "git.example.com", "user", "me");

    assert_eq!(scene.login("git.example.com"), gitlab("git.example.com"));
}

#[test]
fn cli_that_is_missing_is_told_apart_from_a_missing_login() {
    let scene = Scene::new();
    scene.clis.change(|world| {
        world.missing.insert("gh");
    });
    let github = Some(RemoteProvider::Github);
    // Also with a token: without the program, nothing can use it.
    scene.clis.set("GH_TOKEN", TOKEN);
    assert_eq!(scene.login("github.com"), HostLogin::CliMissing(github));
    assert_eq!(scene.login("git.example.com"), HostLogin::Missing(None));

    scene.clis.change(|world| {
        world.missing.insert("glab");
    });
    assert_eq!(scene.login("git.example.com"), HostLogin::CliMissing(None));
}

#[test]
fn cli_that_cannot_run_is_an_error_without_a_token() {
    let scene = Scene::new();
    scene.clis.set("GITLAB_TOKEN", TOKEN);
    scene.clis.change(|world| world.is_broken = true);

    let error = scene
        .state
        .find_login("gitlab.com", &|| true)
        .expect_err("cannot run");

    assert!(matches!(error, WorkpotError::Remote(_)), "{error:?}");
    assert!(!format!("{error} {error:?}").contains(TOKEN));
}

#[test]
fn hosts_come_from_the_catalog_and_from_remote_sources() {
    let directory = tempfile::tempdir().expect("tempdir");
    let repo = directory.path().join("api");
    let git = git2::Repository::init(&repo).expect("init");
    let url = project("acme/platform/api").web_url.expect("url");
    git.remote("origin", &url.replace("git.", "Git."))
        .expect("remote");
    let config = remote("github", "Code.Example.com");
    let state = open(directory.path(), &config, &Clis::default());
    state.register_manual(&repo).expect("register");
    state.run_local_catalog_sync().expect("sync");

    let hosts = state.possible_merge_request_hosts().expect("hosts");

    let expected = ["code.example.com", "git.example.com"].map(String::from);
    assert_eq!(hosts, BTreeSet::from(expected));
}

#[test]
fn token_in_a_variable_is_not_sent_to_another_host_than_the_named_one() {
    let work = "git.example.com";
    for (cli, token, name) in [
        ("glab", "GITLAB_TOKEN", "GITLAB_HOST"),
        ("glab", "GITLAB_TOKEN", "GITLAB_URI"),
        ("gh", "GH_ENTERPRISE_TOKEN", "GH_HOST"),
    ] {
        let scene = Scene::with_config(&remote("gitlab", "gitlab.com"));
        scene.clis.set(token, TOKEN);
        scene.clis.set(name, work);
        scene.clis.store(cli, "code.example.com", "user", "me");

        // `glab` and `gh` themselves would send it there.
        for host in ["gitlab.com", "code.example.com"] {
            let login = scene.login(host);
            assert!(matches!(login, HostLogin::Missing(_)), "{name}, {host}");
        }
        assert!(matches!(scene.login(work), HostLogin::Found(_)), "{name}");
    }
}

#[test]
fn token_for_github_is_not_for_every_company_on_its_servers() {
    let scene = Scene::new();
    scene.clis.set("GH_TOKEN", TOKEN);
    let missing = HostLogin::Missing(Some(RemoteProvider::Github));
    assert_eq!(scene.login("acme.ghe.com"), missing);

    scene.clis.set("GH_HOST", "acme.ghe.com");
    assert_eq!(scene.login("acme.ghe.com"), github("acme.ghe.com"));
    assert_eq!(scene.login("github.com"), github("github.com"));
}
