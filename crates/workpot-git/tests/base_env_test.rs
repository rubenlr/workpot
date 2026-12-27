//! The config and the environment of the user change no answer, and nothing is written to the
//! repository. One test only: it sets variables of this process.

// `clippy.toml` of the library forbids them for its code, not for tests.
#![allow(clippy::disallowed_methods)]

mod base_support;
mod common;

use base_support::*;
use common::{Fixture, fixture};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A stack of three on a parent that was squashed, beside a rewritten one.
fn history(fixture: &Fixture) {
    stack(fixture);
    create(fixture, "top", "HEAD");
    fixture.commit("t1");
    create(fixture, "amended", "main");
    fixture.commit("a1");
    create(fixture, "on-amended", "HEAD");
    fixture.commit("o1");
    switch(fixture, "amended");
    fixture.git(&["commit", "-q", "--amend", "-m", "a1 again"]);
    switch(fixture, "main");
    fixture.git(&["merge", "-q", "--squash", "parent"]);
    fixture.git(&["commit", "-q", "-m", "squashed"]);
    fixture.git(&["push", "-q", "origin", "main"]);
}

fn answers(fixture: &Fixture) -> Vec<String> {
    ["top", "child", "parent", "on-amended", "amended", "child~1"]
        .into_iter()
        .map(|revision| format!("{revision}: {:?}", find(fixture, revision).answer))
        .collect()
}

/// Every file below `folder`, with its content.
fn files(folder: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in std::fs::read_dir(folder).expect("folder") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            files(&path, into);
        } else {
            let content = std::fs::read(&path).expect("file");
            into.insert(path, content);
        }
    }
}

fn written(fixture: &Fixture) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    // Refs, reflogs, config, index, objects and the work tree.
    files(&fixture.work, &mut all);
    all
}

const CONFIG: [(&str, &str); 14] = [
    ("core.abbrev", "4"),
    ("core.warnAmbiguousRefs", "false"),
    ("log.date", "relative"),
    ("log.decorate", "full"),
    ("log.showSignature", "true"),
    ("log.mailmap", "true"),
    ("format.pretty", "oneline"),
    ("color.ui", "always"),
    ("rebase.updateRefs", "true"),
    ("rebase.autoSquash", "true"),
    ("diff.algorithm", "histogram"),
    ("diff.noprefix", "true"),
    ("diff.external", "false"),
    ("merge.conflictStyle", "zdiff3"),
];

#[test]
fn neither_config_nor_environment_changes_an_answer_and_nothing_is_written() {
    let fixture = fixture();
    history(&fixture);
    let before = written(&fixture);

    let plain = answers(&fixture);

    assert_eq!(written(&fixture), before, "the repository was written to");
    // Each rule that was meant to be used has an answer, not an error or an ambiguity.
    assert!(
        plain
            .iter()
            .all(|answer| answer.contains("ambiguous: [], unordered: [], notes: [] })")),
        "{plain:#?}"
    );

    for (key, value) in CONFIG {
        fixture.git(&["config", key, value]);
    }
    assert_eq!(answers(&fixture), plain, "with the config");
    let parameters = "'core.abbrev'='5' 'log.date'='unix' 'diff.renames'='copies'";
    // SAFETY: the only test of this process.
    unsafe {
        std::env::set_var("GIT_CONFIG_PARAMETERS", parameters);
        std::env::set_var("GIT_EXTERNAL_DIFF", "false");
        std::env::set_var("GIT_DIFF_OPTS", "--unified=0");
        std::env::set_var("GIT_PAGER", "false");
        std::env::set_var("GIT_REFLOG_ACTION", "reset");
        std::env::set_var("GIT_NAMESPACE", "elsewhere");
        std::env::set_var("GIT_AUTHOR_DATE", "2001-01-01T00:00:00Z");
    }
    let before = written(&fixture);
    assert_eq!(answers(&fixture), plain, "with the environment");
    assert_eq!(written(&fixture), before, "the repository was written to");
}
