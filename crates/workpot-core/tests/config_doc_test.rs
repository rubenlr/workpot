#![allow(clippy::disallowed_methods)]

use std::fs;
use workpot_core::domain::Config;
use workpot_core::infra::config_doc::{
    add_missing_comments, apply_config_to_document, load_document, render_init_config,
};
use workpot_core::{AppContext, save_config};

#[test]
fn render_init_config_round_trips_through_serde() {
    let config = Config::default();
    let rendered = render_init_config(&config);
    assert!(
        rendered.contains('#'),
        "init config should include comment blocks"
    );
    assert!(
        rendered.contains("{path}"),
        "launch_cmd docs should mention {{path}}"
    );

    let parsed: Config = toml::from_str(&rendered).expect("parse rendered config");
    parsed.validate().expect("validate rendered config");
    assert_eq!(parsed, config);
}

#[test]
fn add_missing_comments_on_bare_serde_output() {
    let bare = toml::to_string_pretty(&Config::default()).expect("serde pretty");
    let mut doc = bare
        .parse::<toml_edit::DocumentMut>()
        .expect("parse bare toml");
    let added = add_missing_comments(&mut doc);
    assert!(added > 0, "bare config should receive comment blocks");
    assert!(
        doc.to_string().contains('#'),
        "annotated config should contain comments"
    );

    let parsed: Config = toml::from_str(&doc.to_string()).expect("parse annotated config");
    assert_eq!(parsed, Config::default());
}

#[test]
fn save_config_preserves_custom_prefix_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let custom = "# my custom note for watch roots\nwatch_roots = []\nexcludes = []\n";
    fs::write(&config_path, custom).expect("write seed config");

    let config = Config::default();
    save_config(&config_path, &config).expect("save config");

    let contents = fs::read_to_string(&config_path).expect("read config");
    assert!(
        contents.contains("# my custom note for watch roots"),
        "custom prefix should be preserved:\n{contents}"
    );
}

#[test]
fn apply_config_to_document_updates_values_not_comments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let initial = render_init_config(&Config::default());
    fs::write(&config_path, &initial).expect("write initial");

    let mut config = Config::default();
    config.excludes.push("/custom/exclude/**".to_string());

    let mut doc = load_document(&config_path).expect("load document");
    apply_config_to_document(&mut doc, &config);
    let updated = doc.to_string();
    assert!(updated.contains("/custom/exclude/**"));
    assert!(
        updated.contains("Glob patterns excluded from local catalog sync"),
        "exclude key comment should remain:\n{updated}"
    );
}

#[test]
fn service_settings_have_defaults_and_documented_limits() {
    let old_file: Config = toml::from_str("watch_roots = []").expect("parse");
    let service = &old_file.service;
    assert_eq!(service.active_days, 14);
    assert_eq!(service.active_refresh_seconds, 60);
    assert_eq!(service.full_sync_minutes, 30);

    for (key, lowest, highest) in [
        ("active_days", 0, 365),
        ("active_refresh_seconds", 5, 3600),
        ("full_sync_minutes", 0, 1440),
    ] {
        let check = |value: u32| {
            let config: Config =
                toml::from_str(&format!("[service]\n{key} = {value}")).expect("parse");
            config.validate()
        };
        assert_eq!(check(lowest), Ok(()));
        assert_eq!(check(highest), Ok(()));
        let too_high = check(highest + 1).expect_err("too high");
        assert!(too_high.contains(&format!("service.{key}")), "{too_high}");
        if lowest > 0 {
            check(lowest - 1).expect_err("too low");
        }
    }
}

#[test]
fn service_settings_are_written_and_commented() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    fs::write(&config_path, "[service]\nactive_days = 3\n").expect("write");
    let mut config: Config = toml::from_str("[service]\nactive_days = 3").expect("parse");
    config.service.active_days = 1;
    config.service.active_refresh_seconds = 20;
    config.service.full_sync_minutes = 0;

    let mut document = render_init_config(&config)
        .parse::<toml_edit::DocumentMut>()
        .expect("parse");
    apply_config_to_document(&mut document, &config);
    let written: Config = toml::from_str(&document.to_string()).expect("parse");
    assert_eq!(written, config);

    let mut document = load_document(&config_path).expect("load");
    assert!(add_missing_comments(&mut document) > 0);
    let commented = document.to_string();
    assert!(commented.contains("# A repo is active"), "{commented}");
}

#[test]
fn time_between_polls_has_a_default_and_limits_and_can_be_off() {
    let parse = |text: &str| toml::from_str::<Config>(text).expect("parse");
    assert_eq!(parse("watch_roots = []").merge_requests.poll_seconds, 90);

    let with = |seconds: u32| parse(&format!("[merge_requests]\npoll_seconds = {seconds}"));
    for fine in [0, 30, 3600] {
        assert_eq!(with(fine).validate(), Ok(()), "{fine}");
    }
    for wrong in [1, 29, 3601] {
        let error = with(wrong).validate().expect_err("outside of the limits");
        assert!(error.contains("merge_requests.poll_seconds"), "{error}");
        assert!(error.contains("0 to turn polling off"), "{error}");
    }

    let config = with(45);
    let mut document = render_init_config(&Config::default())
        .parse::<toml_edit::DocumentMut>()
        .expect("parse");
    apply_config_to_document(&mut document, &config);
    assert_eq!(parse(&document.to_string()), config);

    let bare = "[merge_requests]\npoll_seconds = 45\n";
    let mut document = bare.parse::<toml_edit::DocumentMut>().expect("parse");
    assert!(add_missing_comments(&mut document) > 0);
    let commented = document.to_string();
    let above = commented.split("poll_seconds").next().expect("text");
    assert!(above.contains("# "), "{commented}");
}

#[test]
fn notifications_are_on_until_the_user_turns_them_off() {
    let parse = |text: &str| toml::from_str::<Config>(text).expect("parse");
    assert!(parse("watch_roots = []").notifications.enabled);
    assert!(parse("[notifications]").notifications.enabled);

    let off = "[notifications]\nenabled = false\n";
    let mut document = render_init_config(&Config::default())
        .parse::<toml_edit::DocumentMut>()
        .expect("parse");
    apply_config_to_document(&mut document, &parse(off));
    assert_eq!(parse(&document.to_string()), parse(off));

    let mut document = off.parse::<toml_edit::DocumentMut>().expect("parse");
    assert!(add_missing_comments(&mut document) > 0);
    let commented = document.to_string();
    assert!(
        commented.contains("# Tells when one of yours"),
        "{commented}"
    );
}

/// The comment on the same line belongs to the element before the comma.
#[test]
fn comments_in_a_list_stay_with_their_elements() {
    for (before, excludes, after) in [
        ("[]", vec!["a", "b"], r#"["a", "b"]"#),
        (r#"["a"]"#, vec![], "[]"),
        (r#"["a", "b", "c"]"#, vec!["b", "c"], r#"["b", "c"]"#),
        (r#"["a", "b", "c"]"#, vec!["a", "c"], r#"["a", "c"]"#),
        (r#"["a", "b"]"#, vec!["b", "a"], r#"["b", "a"]"#),
        (r#"["a", "b"]"#, vec!["a"], r#"["a"]"#),
        (r#"["a", "b"]"#, vec!["a", "c"], r#"["a", "c"]"#),
        (
            "[\n  \"a\", # A\n  # of b\n  \"b\", # B\n  \"c\", # C\n]",
            vec!["a", "c"],
            "[\n  \"a\", # A\n  \"c\", # C\n]",
        ),
        (
            "[\n  \"a\", # A\n  \"b\", # B\n]",
            vec!["a"],
            "[\n  \"a\", # A\n]",
        ),
        (
            "[\n  \"a\", # A\n  \"b\", # B\n]",
            vec!["b", "c"],
            "[\n  \"b\", # B\n  \"c\",\n]",
        ),
        ("[\"a\", # A\n]", vec!["a", "b"], "[\"a\", # A\n\"b\",\n]"),
        (
            "[\"a\", # A\n \"b\", \"c\"]",
            vec!["a", "c"],
            "[\"a\", # A\n\"c\"]",
        ),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        fs::write(&config_path, format!("excludes = {before} # list\n")).expect("write");
        let config = Config {
            excludes: excludes.into_iter().map(String::from).collect(),
            ..Config::default()
        };

        save_config(&config_path, &config).expect("save");

        let text = fs::read_to_string(&config_path).expect("read");
        assert_eq!(text, format!("excludes = {after} # list\n"), "{before}");
    }
}

/// Workpot 0.0.9 read these keys. They have no effect any more, and nobody should lose a setting
/// or the use of the file because of them.
#[test]
fn keys_of_an_older_version_still_load_and_stay_in_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let old_keys = "[migration]\ntemp_suffix = \".old\"\nallow_conversion_to_bare_repo = true\n\
                    allow_conversion_to_local_repo = false\ndefault_repo_layout = \"bare\"\n";
    fs::write(&config_path, old_keys).expect("write config");

    let ctx = AppContext::open_with_paths(config_path.clone(), dir.path().join("workpot.db"))
        .expect("open");
    assert_eq!(ctx.config_problem(), None);
    assert_eq!(ctx.config().expect("config").migration.temp_suffix, ".old");
    let root = dir.path().join("code");
    fs::create_dir(&root).expect("mkdir");
    ctx.roots_add(&root).expect("change the file");

    let text = fs::read_to_string(&config_path).expect("read");
    assert!(text.contains(old_keys), "{text}");
}
