//! Documented `config.toml` rendering and comment-preserving updates.

use crate::domain::Config;
use crate::domain::config::{ProjectNameSource, RemoteSource, RepoLayout};
use crate::error::Result;
use crate::infra::config_file;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use toml_edit::{
    Array, ArrayOfTables, DocumentMut, InlineTable, Item, RawString, Table, TableLike, Value,
};

const SETTINGS_TEMPLATE: &str = include_str!("settings.template.toml");

/// `[[remotes]]` array-of-tables key and the per-source table's identifying `name` key.
const REMOTES_KEY: &str = "remotes";
const SOURCE_NAME_KEY: &str = "name";

struct TemplateCache {
    doc: DocumentMut,
    comments: HashMap<String, String>,
    registry_keys: Vec<String>,
}

fn template_key_prefix(key: &toml_edit::Key, table_header: bool) -> Option<&str> {
    let prefix = if table_header {
        key.dotted_decor().prefix()
    } else {
        key.leaf_decor().prefix()
    };
    prefix.and_then(|decor| decor.as_str())
}

fn collect_from_table(
    table: &Table,
    prefix: &str,
    comments: &mut HashMap<String, String>,
    registry_keys: &mut Vec<String>,
) {
    for (name, item) in table.iter() {
        let (key, _) = table
            .get_key_value(name)
            .expect("iter key must exist in table");
        let path = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}.{name}")
        };
        let table_header = item.is_table();
        registry_keys.push(path.clone());
        if let Some(comment) = template_key_prefix(key, table_header) {
            comments.insert(path.clone(), comment.to_string());
        }
        if let Some(nested) = item.as_table() {
            collect_from_table(nested, &path, comments, registry_keys);
        }
    }
}

fn build_template_cache() -> TemplateCache {
    let doc = match SETTINGS_TEMPLATE.parse::<DocumentMut>() {
        Ok(doc) => doc,
        Err(err) => panic!("settings.template.toml must parse as valid TOML: {err}"),
    };
    let mut comments = HashMap::new();
    let mut registry_keys = Vec::new();
    collect_from_table(doc.as_table(), "", &mut comments, &mut registry_keys);
    TemplateCache {
        doc,
        comments,
        registry_keys,
    }
}

fn template_cache() -> &'static TemplateCache {
    static CACHE: OnceLock<TemplateCache> = OnceLock::new();
    CACHE.get_or_init(build_template_cache)
}

const OPTIONAL_FIELD_COMMENTS: &[(&str, &str)] = &[
    (
        "migration.allow_conversion_to_bare_repo",
        "# When true, show \"Convert to bare\" for normal repositories.\n",
    ),
    (
        "migration.allow_conversion_to_local_repo",
        "# When true, show \"Convert to local\" for bare repositories.\n",
    ),
    (
        "migration.default_repo_layout",
        "# Default layout hint for tray convert: bare | local (default: local).\n# Enables convert actions when set to the target layout, even if allow_conversion_* is false.\n",
    ),
];

/// Canonical inline documentation for a config key (dotted path).
fn comment_for_key(path: &str) -> Option<&'static str> {
    template_cache()
        .comments
        .get(path)
        .map(|comment| comment.as_str())
        .or_else(|| {
            OPTIONAL_FIELD_COMMENTS
                .iter()
                .find(|(key, _)| *key == path)
                .map(|(_, comment)| *comment)
        })
}

/// All registry keys derived from the embedded settings template.
pub fn registry_keys() -> &'static [String] {
    &template_cache().registry_keys
}

fn key_prefix_is_empty(key: &toml_edit::KeyMut<'_>, table_header: bool) -> bool {
    let prefix = if table_header {
        key.dotted_decor().prefix()
    } else {
        key.leaf_decor().prefix()
    };
    match prefix {
        None => true,
        Some(prefix) => prefix
            .as_str()
            .unwrap_or("")
            .chars()
            .all(char::is_whitespace),
    }
}

/// Replace the value and keep what is written around it, such as a comment on the same line.
fn assign(item: &mut Item, value: impl Into<Value>) {
    let mut value = value.into();
    if let Some(old) = item.as_value() {
        *value.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(value);
}

fn assign_string(item: &mut Item, text: &str) {
    assign(item, text);
}

fn assign_u32(item: &mut Item, n: u32) {
    assign(item, i64::from(n));
}

fn assign_bool(item: &mut Item, enabled: bool) {
    assign(item, enabled);
}

fn project_name_source_str(source: &ProjectNameSource) -> &'static str {
    match source {
        ProjectNameSource::FolderName => "folder_name",
        ProjectNameSource::Alias => "alias",
    }
}

fn repo_layout_str(layout: &RepoLayout) -> &'static str {
    match layout {
        RepoLayout::Bare => "bare",
        RepoLayout::Local => "local",
    }
}

struct ConfigFieldSpec {
    section: Option<&'static str>,
    key: &'static str,
    comment_path: &'static str,
    is_section: bool,
    #[allow(dead_code)] // used by registry_tests only
    optional: bool,
    write: fn(&Config, &mut Item),
}

const CONFIG_FIELDS: &[ConfigFieldSpec] = &[
    ConfigFieldSpec {
        section: None,
        key: "watch_roots",
        comment_path: "watch_roots",
        is_section: false,
        optional: false,
        write: |c, item| set_path_array(item, &c.watch_roots),
    },
    ConfigFieldSpec {
        section: None,
        key: "excludes",
        comment_path: "excludes",
        is_section: false,
        optional: false,
        write: |c, item| set_string_array(item, &c.excludes),
    },
    ConfigFieldSpec {
        section: None,
        key: "limits",
        comment_path: "limits",
        is_section: true,
        optional: false,
        write: |_, _| {},
    },
    ConfigFieldSpec {
        section: Some("limits"),
        key: "max_watch_roots",
        comment_path: "limits.max_watch_roots",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.limits.max_watch_roots),
    },
    ConfigFieldSpec {
        section: Some("limits"),
        key: "max_repos",
        comment_path: "limits.max_repos",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.limits.max_repos),
    },
    ConfigFieldSpec {
        section: Some("limits"),
        key: "max_remote_repos",
        comment_path: "limits.max_remote_repos",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.limits.max_remote_repos),
    },
    ConfigFieldSpec {
        section: None,
        key: "launch_cmd",
        comment_path: "launch_cmd",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.launch_cmd),
    },
    ConfigFieldSpec {
        section: None,
        key: "push_cmd",
        comment_path: "push_cmd",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.push_cmd),
    },
    ConfigFieldSpec {
        section: None,
        key: "pull_cmd",
        comment_path: "pull_cmd",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.pull_cmd),
    },
    ConfigFieldSpec {
        section: None,
        key: "fetch",
        comment_path: "fetch",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.fetch),
    },
    ConfigFieldSpec {
        section: None,
        key: "max_visible_rows",
        comment_path: "max_visible_rows",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.max_visible_rows),
    },
    ConfigFieldSpec {
        section: None,
        key: "max_pinned",
        comment_path: "max_pinned",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.max_pinned),
    },
    ConfigFieldSpec {
        section: None,
        key: "max_recent_days",
        comment_path: "max_recent_days",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.max_recent_days),
    },
    ConfigFieldSpec {
        section: None,
        key: "min_recent_count",
        comment_path: "min_recent_count",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.min_recent_count),
    },
    ConfigFieldSpec {
        section: None,
        key: "stale_dirty_days",
        comment_path: "stale_dirty_days",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.stale_dirty_days),
    },
    ConfigFieldSpec {
        section: None,
        key: "remote_sync_ttl_minutes",
        comment_path: "remote_sync_ttl_minutes",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.remote_sync_ttl_minutes),
    },
    ConfigFieldSpec {
        section: None,
        key: "service",
        comment_path: "service",
        is_section: true,
        optional: false,
        write: |_, _| {},
    },
    ConfigFieldSpec {
        section: Some("service"),
        key: "active_days",
        comment_path: "service.active_days",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.service.active_days),
    },
    ConfigFieldSpec {
        section: Some("service"),
        key: "active_refresh_seconds",
        comment_path: "service.active_refresh_seconds",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.service.active_refresh_seconds),
    },
    ConfigFieldSpec {
        section: Some("service"),
        key: "full_sync_minutes",
        comment_path: "service.full_sync_minutes",
        is_section: false,
        optional: false,
        write: |c, item| assign_u32(item, c.service.full_sync_minutes),
    },
    ConfigFieldSpec {
        section: None,
        key: "migration",
        comment_path: "migration",
        is_section: true,
        optional: false,
        write: |_, _| {},
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "temp_suffix",
        comment_path: "migration.temp_suffix",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.migration.temp_suffix),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "delete_original",
        comment_path: "migration.delete_original",
        is_section: false,
        optional: false,
        write: |c, item| assign_bool(item, c.migration.delete_original),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "bare_repo_template",
        comment_path: "migration.bare_repo_template",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.migration.bare_repo_template),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "worktree_template",
        comment_path: "migration.worktree_template",
        is_section: false,
        optional: false,
        write: |c, item| assign_string(item, &c.migration.worktree_template),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "project_name_source",
        comment_path: "migration.project_name_source",
        is_section: false,
        optional: false,
        write: |c, item| {
            assign_string(
                item,
                project_name_source_str(&c.migration.project_name_source),
            )
        },
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "allow_conversion_to_bare_repo",
        comment_path: "migration.allow_conversion_to_bare_repo",
        is_section: false,
        optional: true,
        write: |c, item| assign_bool(item, c.migration.allow_conversion_to_bare_repo),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "allow_conversion_to_local_repo",
        comment_path: "migration.allow_conversion_to_local_repo",
        is_section: false,
        optional: true,
        write: |c, item| assign_bool(item, c.migration.allow_conversion_to_local_repo),
    },
    ConfigFieldSpec {
        section: Some("migration"),
        key: "default_repo_layout",
        comment_path: "migration.default_repo_layout",
        is_section: false,
        optional: true,
        write: |c, item| assign_string(item, repo_layout_str(&c.migration.default_repo_layout)),
    },
];

/// Write one setting where it differs, also when the document does not have its key yet.
fn apply_config_field(root: &mut Table, before: &Config, after: &Config, spec: &ConfigFieldSpec) {
    let text_of = |config: &Config| {
        let mut item = Item::None;
        (spec.write)(config, &mut item);
        item.to_string()
    };
    if spec.is_section || text_of(before) == text_of(after) {
        return;
    }
    let table: Option<&mut dyn TableLike> = match spec.section {
        None => Some(root),
        Some(section) => root
            .entry(section)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_like_mut(),
    };
    let Some(table) = table else {
        log::warn!("{} is not in a table", spec.comment_path);
        return;
    };
    if let Some(item) = table.get_mut(spec.key) {
        (spec.write)(after, item);
    } else {
        let mut item = Item::None;
        (spec.write)(after, &mut item);
        table.insert(spec.key, item);
    }
}

fn set_key_prefix_if_empty(
    table: &mut Table,
    key: &str,
    comment_path: &str,
    table_header: bool,
) -> bool {
    let Some((mut user_key, _)) = table.get_key_value_mut(key) else {
        return false;
    };
    if !key_prefix_is_empty(&user_key, table_header) {
        return false;
    }
    let Some(comment) = comment_for_key(comment_path) else {
        return false;
    };
    if table_header {
        user_key.dotted_decor_mut().set_prefix(comment);
    } else {
        user_key.leaf_decor_mut().set_prefix(comment);
    }
    true
}

fn add_comment_for_field(root: &mut Table, spec: &ConfigFieldSpec) -> usize {
    let table_header = spec.is_section;
    match spec.section {
        None => {
            if !root.contains_key(spec.key) {
                return 0;
            }
            usize::from(set_key_prefix_if_empty(
                root,
                spec.key,
                spec.comment_path,
                table_header,
            ))
        }
        Some(section) => {
            if !root.contains_key(section) {
                return 0;
            }
            let Some(section_table) = root.get_mut(section).and_then(Item::as_table_mut) else {
                return 0;
            };
            usize::from(set_key_prefix_if_empty(
                section_table,
                spec.key,
                spec.comment_path,
                table_header,
            ))
        }
    }
}

/// Change only the elements that differ, because others can have comments between them.
fn set_string_array(item: &mut Item, values: &[String]) {
    let Some(array) = item.as_array_mut() else {
        *item = Item::Value(values.iter().map(String::as_str).collect::<Array>().into());
        return;
    };
    for index in (0..array.len()).rev() {
        let text = array.get(index).and_then(Value::as_str);
        if !text.is_some_and(|text| values.iter().any(|value| value == text)) {
            remove_element(array, index);
        }
    }
    let is_beginning = array.len() <= values.len()
        && array
            .iter()
            .zip(values)
            .all(|(element, value)| element.as_str() == Some(value.as_str()));
    if !is_beginning {
        array.clear();
    }
    for value in &values[array.len()..] {
        push_element(array, value.into());
    }
}

/// What the document has between two elements begins with the rest of the line of the first one,
/// where a comment on that one can be. The parser counts all of it to the second one.
fn split_line(between: Option<&RawString>) -> (&str, &str) {
    let between = between.and_then(RawString::as_str).unwrap_or_default();
    between.split_at(between.find('\n').unwrap_or(between.len()))
}

fn join_lines(line: &str, rest: &str) -> String {
    let end = if line.contains('#') && rest.is_empty() {
        "\n"
    } else {
        ""
    };
    format!("{line}{end}{rest}")
}

/// With the comments on it, but not with the one on the element before.
fn remove_element(array: &mut Array, index: usize) {
    let removed = array.remove(index);
    let (line_before, _) = split_line(removed.decor().prefix());
    if let Some(next) = array.get_mut(index) {
        let between = join_lines(line_before, split_line(next.decor().prefix()).1);
        next.decor_mut().set_prefix(between);
    } else {
        // Without the space that goes between two elements.
        let end = join_lines(line_before.trim_end(), split_line(Some(array.trailing())).1);
        array.set_trailing(end);
    }
}

/// On a line of its own when the last element has one.
fn push_element(array: &mut Array, element: Value) {
    let last = array.iter().last();
    let own_line = last.and_then(|last| {
        let prefix = last.decor().prefix()?.as_str()?;
        Some(prefix[prefix.rfind('\n')?..].to_string())
    });
    let indent = match own_line {
        Some(indent) => indent,
        None if array.is_empty() => String::new(),
        None => " ".to_string(),
    };
    let (line_before, end) = split_line(Some(array.trailing()));
    let (prefix, end) = if line_before.contains('#') {
        let indent = if indent.starts_with('\n') {
            &indent
        } else {
            ""
        };
        (join_lines(line_before, indent), end.to_string())
    } else {
        (indent, format!("{line_before}{end}"))
    };
    array.set_trailing(end);
    array.push_formatted(element.decorated(prefix, ""));
}

fn set_path_array(item: &mut Item, values: &[PathBuf]) {
    let paths: Vec<String> = values.iter().map(|p| p.display().to_string()).collect();
    set_string_array(item, &paths);
}

/// Fresh documented config file with canonical comments and the given values.
pub fn render_init_config(config: &Config) -> String {
    let mut doc = template_cache().doc.clone();
    apply_config_to_document(&mut doc, config);
    doc.to_string()
}

/// Parse an existing config file, or build a documented default when missing.
pub fn load_document(path: &Path) -> Result<DocumentMut> {
    if !path.exists() {
        return Ok(template_cache().doc.clone());
    }
    parse_document(&std::fs::read_to_string(path)?)
}

pub(crate) fn parse_document(raw: &str) -> Result<DocumentMut> {
    raw.parse()
        .map_err(|e: toml_edit::TomlError| config_file::error(raw, e.message(), e.span()))
}

/// Update values in-place without modifying key decorations.
pub fn apply_config_to_document(doc: &mut DocumentMut, config: &Config) {
    // What is not a configuration yet has none of the values.
    let before = toml::from_str(&doc.to_string()).unwrap_or_default();
    apply_changes(doc, &before, config);
}

/// Write what differs between `before`, which the document says now, and `after`. Everything else
/// stays as somebody has written it, unknown keys included.
pub(crate) fn apply_changes(doc: &mut DocumentMut, before: &Config, after: &Config) {
    let root = doc.as_table_mut();
    for spec in CONFIG_FIELDS {
        apply_config_field(root, before, after, spec);
    }
    if before.remotes != after.remotes {
        apply_remotes(root, before, &after.remotes);
    }
}

/// Sync `[[remotes]]` with `sources`: update matching tables in place (keeps their comments),
/// drop tables for removed sources, append new ones.
fn apply_remotes(root: &mut Table, before: &Config, sources: &[RemoteSource]) {
    if sources.is_empty() {
        root.remove(REMOTES_KEY);
        return;
    }
    let item = root.entry(REMOTES_KEY).or_insert(Item::None);
    // Also written as `remotes = [{ ... }]`.
    if let Some(array) = item.as_array_mut().filter(|array| !array.is_empty()) {
        apply_inline_remotes(array, before, sources);
        return;
    }
    if !item.is_array_of_tables() {
        *item = Item::ArrayOfTables(ArrayOfTables::new());
    }
    let Some(tables) = item.as_array_of_tables_mut() else {
        return;
    };
    tables.retain(|table| is_among(table, sources));
    for source in sources {
        if let Some(table) = tables.iter_mut().find(|table| is_table_of(*table, source)) {
            write_remote_table(table, before.remote(&source.name), source);
        } else {
            let mut table = Table::new();
            write_remote_table(&mut table, None, source);
            tables.push(table);
        }
    }
}

fn apply_inline_remotes(array: &mut Array, before: &Config, sources: &[RemoteSource]) {
    for index in (0..array.len()).rev() {
        let table = array.get(index).and_then(Value::as_inline_table);
        if !table.is_some_and(|table| is_among(table, sources)) {
            remove_element(array, index);
        }
    }
    for source in sources {
        if let Some(table) = array
            .iter_mut()
            .filter_map(Value::as_inline_table_mut)
            .find(|table| is_table_of(*table, source))
        {
            write_remote_table(table, before.remote(&source.name), source);
        } else {
            let mut table = InlineTable::new();
            write_remote_table(&mut table, None, source);
            push_element(array, table.into());
        }
    }
}

fn is_table_of(table: &dyn TableLike, source: &RemoteSource) -> bool {
    table.get(SOURCE_NAME_KEY).and_then(Item::as_str) == Some(source.name.as_str())
}

fn is_among(table: &dyn TableLike, sources: &[RemoteSource]) -> bool {
    sources.iter().any(|source| is_table_of(table, source))
}

/// Keys and values of a source. `None` stands for a key that is not to be there.
fn remote_fields(source: &RemoteSource) -> [(&'static str, Option<Value>); 9] {
    [
        (SOURCE_NAME_KEY, Some(source.name.as_str().into())),
        ("provider", Some(source.provider.as_str().into())),
        ("host", source.host.as_deref().map(Value::from)),
        ("path", Some(source.path.as_str().into())),
        (
            "clone_root",
            Some(source.clone_root.display().to_string().into()),
        ),
        ("clone_policy", Some(source.clone_policy.as_str().into())),
        ("prune_removed", Some(source.prune_removed.into())),
        ("include_archived", Some(source.include_archived.into())),
        ("protocol", source.protocol.map(|p| p.as_str().into())),
    ]
}

/// Write the fields that differ from `before`, or all of them without one.
fn write_remote_table(
    table: &mut dyn TableLike,
    before: Option<&RemoteSource>,
    source: &RemoteSource,
) {
    let text = |value: &Option<Value>| value.as_ref().map(Value::to_string);
    let old = before.map(remote_fields);
    for (index, (key, value)) in remote_fields(source).into_iter().enumerate() {
        if let Some(old) = &old
            && text(&old[index].1) == text(&value)
        {
            continue;
        }
        match value {
            Some(value) => match table.get_mut(key) {
                Some(item) => assign(item, value),
                None => {
                    table.insert(key, Item::Value(value));
                }
            },
            None => {
                table.remove(key);
            }
        }
    }
}

/// Inject canonical comments only where the key has no existing prefix.
pub fn add_missing_comments(doc: &mut DocumentMut) -> usize {
    let root = doc.as_table_mut();
    let mut added = 0usize;
    for spec in CONFIG_FIELDS {
        added += add_comment_for_field(root, spec);
    }
    added
}

#[cfg(test)]
mod registry_tests {
    use super::{SETTINGS_TEMPLATE, registry_keys};
    use toml_edit::{Array, Table, value};

    #[test]
    fn template_parses_as_default_config() {
        let parsed: crate::domain::Config =
            toml::from_str(SETTINGS_TEMPLATE).expect("parse settings template");
        assert_eq!(parsed, crate::domain::Config::default());
        parsed.validate().expect("default config should validate");
    }

    #[test]
    fn registry_covers_all_config_fields() {
        for spec in super::CONFIG_FIELDS {
            if spec.optional {
                continue;
            }
            assert!(
                registry_keys()
                    .iter()
                    .any(|registered| registered == spec.comment_path),
                "template registry missing key: {}",
                spec.comment_path
            );
        }
    }

    #[test]
    fn optional_config_fields_have_comments() {
        for spec in super::CONFIG_FIELDS {
            if !spec.optional {
                continue;
            }
            assert!(
                super::comment_for_key(spec.comment_path).is_some(),
                "optional field has no comment: {}",
                spec.comment_path
            );
        }
    }

    #[test]
    fn template_has_comments_for_all_config_fields() {
        for spec in super::CONFIG_FIELDS {
            assert!(
                super::comment_for_key(spec.comment_path).is_some(),
                "template key has no comment: {}",
                spec.comment_path
            );
        }
    }

    #[test]
    fn insert_key_comment_minimal() {
        let mut table = Table::new();
        table.insert("watch_roots", value(Array::new()));
        let Some((mut key, _)) = table.get_key_value_mut("watch_roots") else {
            panic!("missing watch_roots");
        };
        key.leaf_decor_mut().set_prefix("# hello\n");
        let s = table.to_string();
        assert!(s.contains("# hello"), "got: {s}");
    }

    #[test]
    fn render_init_config_serializes_key_comments() {
        let rendered = super::render_init_config(&crate::domain::Config::default());
        assert!(
            rendered.contains("Glob patterns excluded from local catalog sync"),
            "rendered config should include key comments:\n{rendered}"
        );
        let doc = rendered
            .parse::<toml_edit::DocumentMut>()
            .expect("parse rendered config");
        let round_trip = doc.to_string();
        assert!(
            round_trip.contains("Glob patterns excluded from local catalog sync"),
            "parsed document should preserve key comments on serialize:\n{round_trip}"
        );
    }

    #[test]
    fn render_init_config_preserves_optional_migration_docs() {
        let rendered = super::render_init_config(&crate::domain::Config::default());
        assert!(
            rendered.contains("# allow_conversion_to_bare_repo"),
            "rendered config should include commented optional migration keys:\n{rendered}"
        );
        assert!(
            rendered.contains("# allow_conversion_to_local_repo"),
            "rendered config should include commented optional migration keys:\n{rendered}"
        );
        assert!(
            rendered.contains("# default_repo_layout"),
            "rendered config should include commented optional migration keys:\n{rendered}"
        );
    }
}
