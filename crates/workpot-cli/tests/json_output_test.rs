//! `--json` and `workpot status`: what `docs/json-output.md` promises, and what a service in
//! trouble looks like.

mod common;

use common::{HANG, Home, Service, answer_clients, output, wait_for, write_script};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use workpot_core::infra::store::open_connection;
use workpot_service::ServiceLock;
use workpot_service::protocol::{host_state, notification_state, problem_code};

/// `status` gives up after 3 seconds. The rest is for a busy machine.
const NOT_LONG: Duration = Duration::from_secs(8);

const HELLO: &str =
    r#"{"id":1,"result":{"service_version":"0.0.1","protocol":1,"pid":7,"started_at":1}}"#;

const BUSY: &str = r#"{"id":null,"error":{"code":"too_many_connections","message":"busy"}}"#;

const UNKNOWN_METHOD: &str =
    r#"{"id":2,"error":{"code":"unknown_method","message":"no method \"service.status\""}}"#;

fn documentation() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/json-output.md");
    fs::read_to_string(path).expect("docs/json-output.md")
}

/// The first two cells of each row of the table under `heading`. The first one is code.
fn documented_table(heading: &str) -> BTreeMap<String, String> {
    let documentation = documentation();
    let (_, section) = documentation
        .split_once(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("no {heading:?}"));
    let rows: BTreeMap<_, _> = section
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .filter_map(|line| {
            let mut cells = line.split('|').skip(1).map(str::trim);
            let name = cells.next()?.strip_prefix('`')?.strip_suffix('`')?;
            Some((name.to_string(), cells.next()?.to_string()))
        })
        .collect();
    assert!(!rows.is_empty(), "no table under {heading:?}");
    rows
}

/// Keys that a table documents, with their types, and the ones that turned up in output.
struct Contract {
    types: BTreeMap<String, String>,
    seen: BTreeSet<String>,
}

impl Contract {
    fn documented_under(heading: &str) -> Self {
        Self {
            types: documented_table(heading),
            seen: BTreeSet::new(),
        }
    }

    fn check(&mut self, output: &Value) {
        assert_eq!(output["schema"], 1);
        self.check_object("", output);
    }

    fn check_object(&mut self, prefix: &str, object: &Value) {
        let object = object.as_object().expect("object");
        let documented: BTreeSet<String> = self
            .types
            .keys()
            .filter_map(|path| path.strip_prefix(prefix))
            .filter(|key| !key.contains('.'))
            .map(str::to_string)
            .collect();
        let printed: BTreeSet<String> = object.keys().cloned().collect();
        assert_eq!(printed, documented, "keys of {prefix:?}");
        for (key, value) in object {
            self.check_value(&format!("{prefix}{key}"), value);
        }
    }

    fn check_value(&mut self, path: &str, value: &Value) {
        self.seen.insert(path.to_string());
        let documented = self.types[path].clone();
        let expected = match documented.strip_suffix(" or null") {
            Some(_) if value.is_null() => return,
            Some(expected) => expected,
            None => &documented,
        };
        let fits = match expected {
            "string" => value.is_string(),
            "integer" => value.is_i64(),
            "boolean" => value.is_boolean(),
            "object" => {
                self.check_object(&format!("{path}."), value);
                true
            }
            "array of strings" => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            "array of objects" => {
                for item in value.as_array().expect(path) {
                    self.check_object(&format!("{path}[]."), item);
                }
                true
            }
            other => panic!("{path}: unknown type {other:?} in the documentation"),
        };
        assert!(fits, "{path} is no {expected}: {value}");
    }

    /// Otherwise a documented key of an object that never turned up could be wrong.
    fn assert_all_seen(&self) {
        let documented: BTreeSet<String> = self.types.keys().cloned().collect();
        assert_eq!(self.seen, documented);
    }
}

fn parse(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn json(home: &Home, args: &[&str]) -> Value {
    let output = home.output(args);
    assert!(output.status.success(), "{output:?}");
    parse(&output)
}

fn succeed(home: &Home, args: &[&str]) {
    let output = home.output(args);
    assert!(output.status.success(), "{args:?}: {output:?}");
}

/// The report of a status that comes in time and with the exit code that is documented for it.
fn status(home: &Home, state: &str, code: i32) -> Value {
    let begun = Instant::now();
    let output = home.output(&["status", "--json"]);
    assert!(begun.elapsed() < NOT_LONG, "{:?}", begun.elapsed());
    let documented = &documented_table("### Service states")[state];
    assert!(
        documented.contains(&code.to_string()),
        "{state}: {documented}"
    );
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let report = parse(&output);
    Contract::documented_under("## `workpot status --json`").check(&report);
    assert_eq!(report["service"]["state"], state, "{report}");
    report
}

/// A status of a service that did not tell it, because of `problem`.
fn unknown_status(home: &Home, state: &str, problem: &str) -> Value {
    let report = status(home, state, 3);
    assert_eq!(report["sync"], Value::Null);
    assert_eq!(report["catalog"], Value::Null);
    assert_eq!(codes(&report), [problem], "{report}");
    let text = home.output(&["status"]);
    assert_eq!(text.status.code(), Some(3), "{text:?}");
    let message = report["problems"][0]["message"].as_str().expect("message");
    let printed = String::from_utf8(text.stdout).expect("text");
    assert!(printed.contains(message), "{printed}");
    report
}

fn codes(report: &Value) -> Vec<&str> {
    let problems = report["problems"].as_array().expect("problems");
    problems
        .iter()
        .map(|problem| problem["code"].as_str().expect("code"))
        .collect()
}

fn git(directory: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    workpot_core::infra::git::scrub_git_env(&mut command);
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let status = command
        .arg("-C")
        .arg(directory)
        .args(identity)
        .args(args)
        .status();
    assert!(status.expect("git").success(), "{args:?}");
}

/// A catalog in which every key of the contract has a value somewhere.
struct Scene {
    home: Home,
    /// A fetch waits while this does not exist.
    gate: PathBuf,
    fetching: PathBuf,
}

impl Scene {
    fn new() -> Self {
        let home = Home::new();
        let path = |name: &str| home.path().join(name);
        let (gate, fetching) = (path("gate"), path("fetching"));
        write_script(
            &path("fetch"),
            &format!(
                "#!/bin/sh\ntouch '{}'\nwhile [ -d '{}' ] && [ ! -e '{}' ]; do sleep 0.02; done\n",
                fetching.display(),
                home.path().display(),
                gate.display()
            ),
        );
        for name in ["pinned", "dirty", "opened", "other"] {
            let repo = path("code").join(name);
            fs::create_dir_all(&repo).expect("mkdir");
            git(&repo, &["init", "-q", "-b", "main"]);
            if name == "opened" {
                let url = "https://git.example.com/acme/opened.git";
                git(&repo, &["remote", "add", "origin", url]);
                git(&repo, &["checkout", "-q", "-b", "ABC-123-cache"]);
            }
            fs::write(repo.join("file"), "1").expect("file");
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-q", "-m", "one"]);
        }
        fs::write(path("code/dirty/file"), "2").expect("change");
        fs::create_dir_all(home.config_file().parent().expect("parent")).expect("mkdir");
        let config = format!(
            "watch_roots = [\"{}\"]\nfetch = \"{} {{path}}\"\n\
             [merge_requests]\npoll_seconds = 0\n",
            path("code").display(),
            path("fetch").display()
        );
        fs::write(home.config_file(), config).expect("config");
        fs::write(&gate, "").expect("open the gate");
        Self {
            home,
            gate,
            fetching,
        }
    }

    /// Index `api` and `web` with a `glab` that knows no other repos.
    fn add_remote(&self) {
        let repo = |name: &str| {
            format!(
                r#"{{"path_with_namespace":"acme/platform/{name}","path":"{name}",
                "web_url":"https://git.example.com/acme/platform/{name}",
                "http_url_to_repo":"https://me:hunter2@git.example.com/acme/platform/{name}.git",
                "ssh_url_to_repo":"git@git.example.com:acme/platform/{name}.git",
                "default_branch":"main","archived":false,"description":"About {name}"}}"#
            )
        };
        self.answer_as_glab(&format!(
            "cat <<'JSON'\n[{},{}]\nJSON",
            repo("api"),
            repo("web")
        ));
        let clones = self.home.path().join("clones").display().to_string();
        let source = ["acme/platform", "--provider", "gitlab"];
        let place = ["--host", "git.example.com", "--clone-root", &clones];
        let args = [&["remotes", "add"][..], &source, &place].concat();
        succeed(&self.home, &args);
    }

    fn answer_as_glab(&self, listing: &str) {
        let script =
            format!("#!/bin/sh\ncase \"$*\" in\n*groups/*) {listing}\n;;\n*) echo ssh ;;\nesac\n");
        write_script(&self.home.path().join("cli/glab"), &script);
    }

    fn change_catalog(&self, sql: &str) {
        let database = self.home.data_dir().join("workpot.db");
        let connection = open_connection(&database).expect("catalog");
        connection.execute_batch(sql).expect(sql);
    }

    fn describe_repos(&self) {
        for args in [
            &["pin", "pinned"][..],
            &["alias", "other", "Something else"],
            &["note", "other", "A note"],
            &["tag", "add", "other", "work"],
        ] {
            succeed(&self.home, args);
        }
        self.change_catalog(
            "UPDATE locations SET last_opened_at = unixepoch() WHERE name = 'opened';
             UPDATE locations SET ahead = 1, behind = 2 WHERE name = 'dirty';
             UPDATE locations SET is_dirty = NULL,
                 git_state_error = 'no https://me:hunter2@git.example.com/other.git'
             WHERE name = 'other';
             INSERT INTO mr_hosts (host, provider, user_name, last_success_at, was_complete)
             VALUES ('git.example.com', 'gitlab', 'me', 1000, 1);
             INSERT INTO merge_requests (host, project_path, number, provider, title, web_url,
                 state, draft, source_branch, target_branch, source_project_path, author,
                 is_author, is_assignee, is_reviewer, updated_at, fetched_at)
             VALUES ('git.example.com', 'acme/opened', 12, 'gitlab', 'ABC-123 Add a cache',
                 'https://git.example.com/acme/opened/-/merge_requests/12', 'open', 1,
                 'ABC-123-cache', 'main', 'acme/opened', 'me', 1, 0, 0, 900, 1000);",
        );
    }

    /// Start a sync that hangs until the gate opens.
    fn hold_a_sync(&self) -> Service {
        fs::remove_file(&self.gate).expect("close the gate");
        // Left by an earlier sync, if there was one.
        fs::remove_file(&self.fetching).ok();
        let sync = self.home.spawn(&["sync", "local"]);
        wait_for("the sync to fetch", || self.fetching.exists());
        sync
    }

    fn release(&self, mut sync: Service) {
        fs::write(&self.gate, "").expect("open the gate");
        assert!(sync.wait().success());
    }
}

/// Starts a service that finds the `glab` of the scene.
fn start_with_glab(scene: &Scene) -> Service {
    let mut serve = scene.home.command(&["serve"]);
    serve.env("WORKPOT_CLI_DIR", scene.home.path().join("cli"));
    serve.stdout(Stdio::null()).stderr(Stdio::null());
    let child = serve.spawn().expect("serve");
    let service = Service { child };
    scene.home.wait_for_service(service.pid());
    service
}

#[test]
fn list_and_search_print_exactly_the_documented_keys() {
    let scene = Scene::new();
    let _service = start_with_glab(&scene);
    succeed(&scene.home, &["sync", "local"]);
    scene.add_remote();
    scene.describe_repos();
    let begun = Instant::now();

    let list = json(&scene.home, &["list", "--json"]);

    let mut contract =
        Contract::documented_under("## `workpot list --json` and `workpot search QUERY --json`");
    contract.check(&list);
    contract.assert_all_seen();
    let repos = list["repos"].as_array().expect("repos");
    let sections: Vec<_> = repos
        .iter()
        .map(|repo| (repo["section"].as_str(), repo["name"].as_str()))
        .collect();
    assert_eq!(
        sections,
        [
            (Some("pinned"), Some("pinned")),
            (Some("dirty"), Some("dirty")),
            (Some("recent"), Some("opened")),
            (Some("rest"), Some("other")),
        ]
    );
    let (dirty, other) = (&repos[1], &repos[3]);
    assert_eq!(dirty["is_dirty"], true);
    assert_eq!((&dirty["ahead"], &dirty["behind"]), (&1.into(), &2.into()));
    assert_eq!(dirty["alias"], Value::Null);
    assert_eq!(other["is_dirty"], Value::Null);
    assert_eq!(other["alias"], "Something else");
    assert_eq!(other["note"], "A note");
    assert_eq!(other["tags"], serde_json::json!(["work"]));
    assert_eq!(
        other["git_error"],
        "no https://***@git.example.com/other.git"
    );
    let api = &list["uncloned"][0];
    assert_eq!(api["full_path"], "acme/platform/api");
    assert_eq!(
        api["https_url"],
        "https://***@git.example.com/acme/platform/api.git"
    );

    // The service refreshes the pinned and opened repos meanwhile, which changes when their state
    // was last read. So this compares with a catalog that is the same before and after the search.
    let mut before = list;
    let everything = loop {
        let everything = json(&scene.home, &["search", " ", "--json"]);
        let after = json(&scene.home, &["list", "--json"]);
        if before == after {
            break everything;
        }
        assert!(begun.elapsed() < HANG, "the catalog never stays the same");
        before = after;
    };
    assert_eq!(everything, before);
    // The search also looks at paths, and "web" alone can be in the random name of the home.
    let found = json(&scene.home, &["search", "platform/web", "--json"]);
    contract.check(&found);
    assert_eq!(found["repos"], serde_json::json!([]));
    assert_eq!(found["uncloned"].as_array().map(Vec::len), Some(1));
    assert_eq!(found["uncloned"][0]["name"], "web");
}

#[test]
fn mrs_prints_exactly_the_documented_keys() {
    let scene = Scene::new();
    let _service = start_with_glab(&scene);
    succeed(&scene.home, &["sync", "local"]);
    scene.describe_repos();

    let list = json(&scene.home, &["mrs", "--json"]);

    let mut contract = Contract::documented_under("## `workpot mrs --json`");
    contract.check(&list);
    contract.assert_all_seen();
    assert_eq!(list["hosts"][0]["state"], host_state::OK);
    let listed = &list["merge_requests"][0];
    assert_eq!(listed["reference"], "!12");
    assert_eq!(listed["status"], "draft");
    let checkout = &listed["checkouts"][0];
    assert_eq!(checkout["path"], checkout["repo"]);
}

#[test]
fn every_state_of_hosts_and_notifications_is_documented() {
    for (title, known) in [
        ("### Host states", host_state::ALL),
        ("### Notification states", notification_state::ALL),
    ] {
        let documented = documented_table(title);
        let known: BTreeSet<&str> = known.iter().copied().collect();
        let documented: BTreeSet<&str> = documented.keys().map(String::as_str).collect();
        assert_eq!(documented, known);
    }
}

#[test]
fn status_prints_exactly_the_documented_keys_also_while_a_sync_runs() {
    let scene = Scene::new();
    let _service = start_with_glab(&scene);
    succeed(&scene.home, &["sync", "local"]);
    scene.add_remote();
    scene.answer_as_glab("echo 'no https://me:hunter2@git.example.com/api' >&2; exit 1");
    succeed(&scene.home, &["sync", "remote"]);
    scene.describe_repos();
    let sync = scene.hold_a_sync();

    let report = status(&scene.home, "running", 0);

    scene.release(sync);
    let mut contract = Contract::documented_under("## `workpot status --json`");
    contract.check(&report);
    contract.assert_all_seen();
    assert_eq!(report["service"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["sync"]["running"]["scope"], "local");
    assert_eq!(report["sync"]["last_local"]["status"], "ok");
    assert_eq!(report["sync"]["last_remote"][0]["remote"], "platform");
    assert_eq!(report["sync"]["last_remote"][0]["status"], "error");
    let catalog = &report["catalog"];
    assert_eq!(catalog["repos"], 4);
    for key in ["dirty", "ahead", "behind"] {
        assert_eq!(catalog[key], 1, "{key}: {catalog}");
    }
    assert_eq!(catalog["git_errors"][0]["name"], "other");
    assert_eq!(codes(&report), [problem_code::REMOTE_SYNC_FAILED]);
    assert!(!report.to_string().contains("hunter2"), "{report}");

    let after = status(&scene.home, "running", 0);
    assert_eq!(after["sync"]["running"], Value::Null);
}

#[test]
fn every_problem_code_is_documented() {
    let documented = documented_table("### Problem codes");
    let known: BTreeSet<&str> = problem_code::ALL.iter().copied().collect();
    assert_eq!(
        documented
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        known
    );
}

#[test]
fn status_without_a_service_says_so_and_starts_none() {
    let home = Home::new();

    let report = status(&home, "not_running", 0);

    assert_eq!(report["service"]["pid"], Value::Null);
    assert_eq!(codes(&report), [""; 0]);
    let text = home.output(&["status"]);
    assert!(text.status.success(), "{text:?}");
    assert!(text.stdout.starts_with(b"service: not running"), "{text:?}");
    let left: Vec<_> = fs::read_dir(home.path()).expect("home").collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn socket_of_a_killed_service_counts_as_no_service() {
    let home = Home::new();
    let mut service = home.start();
    service.signal("KILL");
    service.wait();
    assert!(home.socket().exists(), "a killed service cannot clean up");

    status(&home, "not_running", 0);
}

#[test]
fn suspended_service_is_unresponsive() {
    let home = Home::new();
    let service = home.start();
    service.signal("STOP");

    let report = unknown_status(&home, "unresponsive", problem_code::SERVICE_UNRESPONSIVE);

    service.signal("CONT");
    assert_eq!(report["service"]["pid"], Value::Null);
    status(&home, "running", 0);
}

#[test]
fn service_that_holds_the_catalog_without_listening_is_told_apart() {
    let home = Home::new();
    fs::create_dir_all(home.data_dir()).expect("mkdir");
    let lock = ServiceLock::try_acquire(&home.data_dir().join("workpot.lock")).expect("lock");
    assert!(lock.is_some());

    unknown_status(&home, "not_listening", problem_code::SERVICE_NOT_LISTENING);

    drop(lock);
    status(&home, "not_running", 0);
}

#[test]
fn status_waits_for_a_service_that_is_just_starting() {
    let home = Home::new();
    fs::create_dir_all(home.data_dir()).expect("mkdir");
    let lock = ServiceLock::try_acquire(&home.data_dir().join("workpot.lock")).expect("lock");
    let mut early = home.command(&["status", "--json"]);
    early.stdout(Stdio::null());
    let early = early.spawn().expect("status");
    let mut waiting = Service { child: early };
    // Time to look once. When it takes longer it finds the service at once, which is fine too.
    std::thread::sleep(Duration::from_millis(300));
    assert!(waiting.is_running(), "gave up on a service that starts");
    let service = answer_clients(&home, vec![vec![HELLO, UNKNOWN_METHOD]]);

    assert_eq!(waiting.wait().code(), Some(3));

    service.join().expect("service");
    drop(lock);
}

#[test]
fn older_service_without_the_method_is_running_but_outdated() {
    let home = Home::new();
    let service = answer_clients(&home, vec![vec![HELLO, UNKNOWN_METHOD]; 2]);

    let report = unknown_status(&home, "running", problem_code::SERVICE_OUTDATED);

    service.join().expect("service");
    assert_eq!(report["service"]["version"], "0.0.1");
    assert_eq!(report["service"]["pid"], 7);
    let message = report["problems"][0]["message"].as_str().expect("message");
    assert!(message.contains("workpot serve --stop"), "{message}");
}

#[test]
fn service_of_another_protocol_is_running_but_incompatible() {
    let home = Home::new();
    let refused = concat!(
        r#"{"id":1,"error":{"code":"unsupported_protocol","message":"no","#,
        r#""service_version":"9.8.7","protocol":2}}"#
    );
    let service = answer_clients(&home, vec![vec![refused]; 2]);

    let report = unknown_status(&home, "running", problem_code::SERVICE_INCOMPATIBLE);

    service.join().expect("service");
    assert_eq!(report["service"]["version"], "9.8.7");
    assert_eq!(report["service"]["protocol"], 2);
}

#[test]
fn service_that_cannot_read_its_catalog_is_running_with_a_problem() {
    let home = Home::new();
    let broken = r#"{"id":2,"error":{"code":"internal","message":"disk full"}}"#;
    let service = answer_clients(&home, vec![vec![HELLO, broken]; 2]);

    let report = unknown_status(&home, "running", problem_code::STATUS_FAILED);

    service.join().expect("service");
    let message = report["problems"][0]["message"].as_str().expect("message");
    assert!(message.contains("disk full"), "{message}");
}

#[test]
fn service_without_a_proper_answer_is_unresponsive() {
    let hello = concat!(
        r#"{"id":1,"result":{"protocol":1,"pid":7,"started_at":1,"service_version":""#,
        env!("CARGO_PKG_VERSION"),
        r#""}}"#
    );
    for answers in [vec!["not json"], vec![hello, "not json"]] {
        let home = Home::new();
        let service = answer_clients(&home, vec![answers; 2]);
        unknown_status(&home, "unresponsive", problem_code::SERVICE_UNRESPONSIVE);
        service.join().expect("service");
    }
}

#[test]
fn service_that_stays_busy_is_unresponsive() {
    let home = Home::new();
    // More than one status can ask for in its time. The rest ends with the test.
    let _service = answer_clients(&home, vec![vec![BUSY]; 10_000]);

    let report = status(&home, "unresponsive", 3);

    assert_eq!(codes(&report), [problem_code::SERVICE_UNRESPONSIVE]);
    let message = report["problems"][0]["message"].as_str().expect("message");
    assert!(message.starts_with("busy"), "hides the reason: {message}");
}

#[test]
fn busy_service_is_asked_again() {
    let home = Home::new();
    let stopping = r#"{"id":1,"error":{"code":"stopping","message":"stopping"}}"#;
    let service = answer_clients(
        &home,
        vec![
            vec![BUSY],
            vec![stopping],
            vec![],
            vec![HELLO, UNKNOWN_METHOD],
        ],
    );

    let report = status(&home, "running", 3);

    service.join().expect("service");
    assert_eq!(codes(&report), [problem_code::SERVICE_OUTDATED]);
}

#[test]
fn failed_local_sync_is_a_problem_of_a_running_service() {
    let home = Home::new();
    let root = home.path().join("root");
    for name in ["a", "b"] {
        fs::create_dir_all(root.join(name)).expect("mkdir");
        git(&root.join(name), &["init", "-q"]);
    }
    fs::create_dir_all(home.config_file().parent().expect("parent")).expect("mkdir");
    let config = format!(
        "watch_roots = [\"{}\"]\n[limits]\nmax_repos = 1\n",
        root.display()
    );
    fs::write(home.config_file(), config).expect("config");
    assert_eq!(home.output(&["sync", "local"]).status.code(), Some(1));

    let report = status(&home, "running", 0);

    assert_eq!(report["sync"]["last_local"]["status"], "error");
    assert_eq!(codes(&report), [problem_code::LOCAL_SYNC_FAILED]);
    let message = report["problems"][0]["message"].as_str().expect("message");
    assert!(message.contains("exceeds max 1"), "{message}");
}

#[test]
fn service_of_another_version_tells_its_status_with_a_problem() {
    let home = Home::new();
    let told = concat!(
        r#"{"id":2,"result":{"sync":{"running":null,"last_local":null,"last_remote":[]},"#,
        r#""catalog":{"repos":0,"dirty":0,"ahead":0,"behind":0,"git_errors":[]},"#,
        r#""problems":[{"code":"from_the_future","message":"new"}],"new_key":1}}"#
    );
    let service = answer_clients(&home, vec![vec![HELLO, told]]);

    let report = status(&home, "running", 0);

    service.join().expect("service");
    assert_eq!(
        codes(&report),
        [problem_code::SERVICE_VERSION_DIFFERS, "from_the_future"]
    );
}

#[test]
fn status_in_the_form_of_another_version_is_no_hung_service() {
    let home = Home::new();
    let told = r#"{"id":2,"result":{"sync":"in another form"}}"#;
    let service = answer_clients(&home, vec![vec![HELLO, told]; 2]);

    let report = unknown_status(&home, "running", problem_code::SERVICE_VERSION_DIFFERS);

    service.join().expect("service");
    assert_eq!(report["service"]["version"], "0.0.1");
    let message = report["problems"][0]["message"].as_str().expect("message");
    assert!(message.contains("workpot serve --stop"), "{message}");
}

#[test]
fn socket_that_cannot_be_used_is_unreachable() {
    let home = Home::new();
    let mut command = home.command(&["status", "--json"]);
    command.env("WORKPOT_SOCKET", home.path().join("x".repeat(200)));

    let output = output(command);

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let report = parse(&output);
    assert_eq!(report["service"]["state"], "unreachable");
    assert_eq!(codes(&report), [problem_code::SERVICE_UNREACHABLE]);
}

#[test]
fn failed_command_prints_no_json() {
    let home = Home::new();
    fs::create_dir_all(home.config_file().parent().expect("parent")).expect("mkdir");
    fs::write(home.config_file(), "watch_roots = [").expect("config");

    for args in [&["list", "--json"][..], &["search", "x", "--json"]] {
        let output = home.output(args);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout, b"", "{output:?}");
        assert!(!output.stderr.is_empty());
    }
}
