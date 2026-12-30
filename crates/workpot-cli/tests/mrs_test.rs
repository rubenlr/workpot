//! `workpot mrs`, and what `list` and `status` say about merge requests. The service runs a
//! `glab` that answers from a file, and never a real one.

mod common;
#[path = "../../workpot-core/tests/mr_hosts/mod.rs"]
mod mr_hosts;

use common::{Home, Service, answer_clients, wait_for, write_script};
use mr_hosts::gitlab::{AUTHORED, REVIEW, data, node, page};
use mr_hosts::with;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use workpot_core::infra::store::open_connection;

const HOST: &str = "git.example.com";

const HELLO: &str =
    r#"{"id":1,"result":{"service_version":"0.0.1","protocol":1,"pid":7,"started_at":1}}"#;

/// A repo with the branch of a merge request, and a service that polls only when it is told to.
struct Scene {
    home: Home,
    service: Service,
}

impl Scene {
    fn start() -> Self {
        let home = Home::new();
        let repo = home.path().join("code/api");
        fs::create_dir_all(&repo).expect("mkdir");
        let git = |args: &[&str]| {
            let mut git = Command::new("git");
            workpot_core::infra::git::scrub_git_env(&mut git);
            let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            let git = git.arg("-C").arg(&repo).args(identity);
            let status = git.args(args).status();
            assert!(status.expect("git").success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "ABC-123-cache"]);
        let url = format!("https://{HOST}/acme/platform.git");
        git(&["remote", "add", "origin", &url]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        fs::create_dir_all(home.config_file().parent().expect("parent")).expect("mkdir");
        let config = format!(
            "watch_roots = [\"{}\"]\nfetch = \"\"\n[merge_requests]\npoll_seconds = 0\n",
            home.path().join("code").display()
        );
        fs::write(home.config_file(), config).expect("config");
        let answer = home.path().join("answer.json");
        // Fails like the real one without the VPN, as long as there is no answer.
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n\
             'config get token --host {HOST}') echo a-token ;;\n\
             'config get '*) exit 1 ;;\n\
             *graphql*) cat '{}' 2>/dev/null || {{ echo 'Post \"https://{HOST}/api/graphql\": dial \
             tcp: lookup {HOST}: no such host' >&2; exit 1; }} ;;\n\
             *) echo unexpected >&2; exit 1 ;;\nesac\n",
            answer.display()
        );
        write_script(&home.path().join("cli/glab"), &script);
        let service = home.start();
        let scene = Self { home, service };
        scene.succeed(&["sync", "local"]);
        scene
    }

    fn answer(&self) -> PathBuf {
        self.home.path().join("answer.json")
    }

    /// One to review, and one that a bot wrote for the user.
    fn host_answers(&self) {
        let by_bot = with(
            node(43),
            json!({
                "title": "Update rust crate serde",
                "sourceBranch": "renovate/serde",
                "author": { "username": "renovate", "bot": true },
            }),
        );
        let hostile = with(
            node(42),
            json!({ "title": "ABC-123 \u{1b}[31mAdd\u{202e} a\ncache" }),
        );
        let lists = data(&[(REVIEW, page([by_bot, hostile])), (AUTHORED, page([]))]);
        fs::write(self.answer(), lists.to_string()).expect("answer");
    }

    fn host_is_away(&self) {
        fs::remove_file(self.answer()).expect("remove");
    }

    fn succeed(&self, args: &[&str]) -> String {
        text(&self.home.output(args))
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.succeed(args)).expect("JSON")
    }
}

fn text(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout.clone()).expect("utf8")
}

#[test]
fn stored_merge_requests_are_shown_with_their_age_while_the_host_is_away() {
    let scene = Scene::start();
    scene.host_answers();
    let fresh = scene.succeed(&["mrs", "--refresh"]);
    assert!(fresh.contains("!42"), "{fresh}");
    assert!(!fresh.contains("cannot be reached"), "{fresh}");
    scene.host_is_away();
    let catalog = open_connection(&scene.home.data_dir().join("workpot.db")).expect("catalog");
    catalog
        .execute_batch("UPDATE mr_hosts SET last_success_at = unixepoch() - 7230")
        .expect("two hours pass");

    for args in [&["mrs", "--refresh"][..], &["mrs"]] {
        let printed = scene.succeed(args);

        let (table, about_host) = printed.rsplit_once("\n\n").expect("two parts");
        assert!(table.contains("ABC-123 Add a cache"), "{printed}");
        assert_eq!(
            about_host,
            format!("{HOST} cannot be reached; its merge requests are from 2h ago\n")
        );
    }
    let status = scene.succeed(&["status"]);
    let line =
        format!("last answer about merge requests from {HOST}: 2h ago (cannot be reached now)");
    assert!(status.lines().any(|printed| printed == line), "{status}");
    let host = &scene.json(&["mrs", "--json"])["hosts"][0];
    assert_eq!(host["state"], "unreachable");
    assert!(
        host["error"]
            .as_str()
            .expect("error")
            .contains("no such host")
    );
}

#[test]
fn bots_have_a_section_of_their_own_and_a_mark_in_the_json() {
    let scene = Scene::start();
    scene.host_answers();

    let printed = scene.succeed(&["mrs", "--refresh"]);

    let (people, bots) = printed
        .split_once("\nfrom dependency bots:\n")
        .expect("a section");
    assert!(
        people.contains("!42") && !people.contains("!43"),
        "{printed}"
    );
    assert!(bots.contains("!43") && !bots.contains("!42"), "{printed}");
    let list = scene.json(&["mrs", "--json"]);
    let marks: Vec<_> = list["merge_requests"]
        .as_array()
        .expect("list")
        .iter()
        .map(|mr| {
            (
                mr["reference"].clone(),
                mr["is_from_dependency_bot"].clone(),
            )
        })
        .collect();
    assert_eq!(
        marks,
        [("!42".into(), false.into()), ("!43".into(), true.into())]
    );
}

#[test]
fn list_shows_the_merge_request_of_a_checkout() {
    let scene = Scene::start();
    scene.host_answers();
    let mrs = scene.succeed(&["mrs", "--refresh"]);
    assert!(mrs.starts_with("needs you  !42  platform  api  "), "{mrs}");
    // What others write cannot reach the terminal as a command.
    assert!(!mrs.contains(['\u{1b}', '\u{202e}']), "{mrs:?}");

    for args in [&["list"][..], &["search", "api"]] {
        let printed = scene.succeed(args);
        let row = printed.lines().next().expect("a row");
        assert!(row.ends_with(" ABC-123-cache (!42 needs you)"), "{row}");
    }
    let repo = &scene.json(&["list", "--json"])["repos"][0];
    let expected = json!([{
        "reference": "!42",
        "status": "needs_you",
        "web_url": format!("https://{HOST}/acme/platform/-/merge_requests/42"),
        "checkout": repo["path"],
    }]);
    assert_eq!(repo["merge_requests"], expected);
}

#[test]
fn without_a_login_it_says_how_to_log_in() {
    let mut scene = Scene::start();
    write_script(&scene.home.path().join("cli/glab"), "#!/bin/sh\nexit 1\n");

    let printed = scene.succeed(&["mrs", "--refresh"]);

    for command in ["glab auth login", "gh auth login"] {
        assert!(printed.contains(command), "{printed}");
    }
    assert!(!printed.contains("no open merge requests"), "{printed}");
    assert!(scene.service.is_running());
}

#[test]
fn cli_that_the_service_does_not_find_is_named() {
    let scene = Scene::start();
    scene.host_answers();
    scene.succeed(&["mrs", "--refresh"]);
    fs::remove_file(scene.home.path().join("cli/glab")).expect("remove");

    let printed = scene.succeed(&["mrs", "--refresh"]);

    assert!(printed.contains("!42"), "{printed}");
    assert!(printed.contains("`glab` was not found"), "{printed}");
    assert!(printed.contains("~/.local/bin"), "{printed}");
}

#[test]
fn older_service_cannot_tell_merge_requests_and_the_message_says_why() {
    let home = Home::new();
    let unknown = r#"{"id":2,"error":{"code":"unknown_method","message":"no method"}}"#;
    let service = answer_clients(&home, vec![vec![HELLO, unknown]; 2]);
    for args in [&["mrs"][..], &["mrs", "--refresh"]] {
        let output = home.output(args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains("older build"), "{message}");
        assert!(message.contains("workpot serve --stop"), "{message}");
    }
    service.join().expect("service");
}

#[test]
fn list_works_with_an_older_service() {
    let home = Home::new();
    let service = answer_clients(
        &home,
        vec![vec![
            HELLO,
            r#"{"id":2,"result":{"repos":[]}}"#,
            r#"{"id":3,"error":{"code":"unknown_method","message":"no method"}}"#,
            r#"{"id":4,"result":{}}"#,
            r#"{"id":5,"result":{"repos":[]}}"#,
        ]],
    );
    text(&home.output(&["list", "--json"]));
    service.join().expect("service");
}

#[test]
fn log_names_a_host_that_stays_away_once() {
    let mut scene = Scene::start();
    scene.succeed(&["serve", "--stop"]);
    scene.service.wait();

    // The first one starts a service that writes a log.
    for _ in 0..3 {
        scene.succeed(&["mrs", "--refresh"]);
    }

    let log = scene.home.service_log();
    let about_polls = log.matches("cannot poll merge requests").count();
    assert_eq!(about_polls, 1, "{log}");
    assert!(!log.contains("a-token"), "{log}");
}

#[test]
fn review_request_reaches_the_notifier_and_one_that_is_missing_is_no_problem() {
    let mut scene = Scene::start();
    scene.succeed(&["serve", "--stop"]);
    scene.service.wait();
    let to_review = |numbers: &[u64]| {
        let nodes = numbers.iter().map(|number| {
            let title = format!("-e \"{number}\" <b>\\074");
            with(node(*number), json!({ "title": title }))
        });
        let lists = data(&[(REVIEW, page(nodes)), (AUTHORED, page([]))]);
        fs::write(scene.answer(), lists.to_string()).expect("answer");
        scene.succeed(&["mrs", "--refresh"]);
    };
    let notifications = || scene.json(&["status", "--json"])["notifications"].clone();
    to_review(&[]);
    assert_eq!(
        notifications(),
        json!({ "state": "pending", "error": null })
    );

    to_review(&[1]);
    wait_for("the attempt", || notifications()["state"] == "failed");
    to_review(&[1, 3]);
    let program = if cfg!(target_os = "macos") {
        "osascript"
    } else {
        "notify-send"
    };
    let error = format!("`{program}` was not found");
    assert_eq!(notifications()["error"], error);
    let status = scene.succeed(&["status"]);
    assert!(status.contains(&error), "{status}");
    assert!(!status.contains("problems:"), "{status}");

    let shown = scene.home.path().join("shown");
    let shown_path = shown.display().to_string();
    let script = format!(
        "#!/bin/sh\nfor text; do :; done\nprintf '%s' \"$text\" > '{}'\n",
        shown.display()
    );
    write_script(&scene.home.path().join("cli").join(program), &script);
    to_review(&[1, 3, 2]);
    wait_for("the notification", || notifications()["state"] == "ok");
    let body = if cfg!(target_os = "macos") {
        "-e \"2\" <b>\\074 (acme/platform)"
    } else {
        "-e \"2\" &lt;b&gt;\\\\074 (acme/platform)"
    };
    assert_eq!(fs::read_to_string(shown).expect("shown"), body);
    assert_eq!(notifications()["error"], Value::Null);
    let log = scene.home.service_log();
    assert_eq!(
        log.matches("cannot show a notification").count(),
        1,
        "{log}"
    );

    if cfg!(target_os = "macos") {
        let clicked = scene.home.path().join("clicked");
        let script = script.replace(&*shown_path, &clicked.display().to_string());
        write_script(&scene.home.path().join("cli/terminal-notifier"), &script);
        to_review(&[1, 3, 2, 4]);
        wait_for("the one with a link", || clicked.exists());
        wait_for("its text", || {
            fs::read_to_string(&clicked).expect("clicked")
                == format!("\\https://{HOST}/acme/platform/-/merge_requests/4")
        });
    }
}
