//! `config.toml` on disk: reading it, telling whether it can be used, and replacing it.
//!
//! People edit the file with programs of all kinds while Workpot runs. So it can be missing or
//! half written at any moment, be a link to another place, and change while Workpot writes it.

use crate::domain::Config;
use crate::error::{Result, WorkpotError};
use crate::infra::config_doc;
use crate::infra::unattended::printable;
use crate::services::discovery;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::ops::Range;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// Without it, an empty or cut-off file would mean that there are no watch roots.
const WATCH_ROOTS_KEY: &str = "watch_roots";

/// Nobody writes a small file for that long, so whoever has left it there has crashed.
const STALE_AFTER: Duration = Duration::from_secs(5);

const RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// What is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Content {
    Text(String),
    Missing,
    /// With the reason.
    Unreadable(String),
}

pub(crate) fn read(path: &Path) -> Content {
    match fs::read_to_string(path) {
        Ok(text) => Content::Text(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Content::Missing,
        Err(e) => Content::Unreadable(e.to_string()),
    }
}

/// Is another one after every write, also when the content is the same again.
pub(crate) fn stamp(path: &Path) -> Option<(u64, i64, i64)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.ino(), metadata.mtime(), metadata.mtime_nsec()))
}

/// Parse the file and validate it.
pub(crate) fn parse(raw: &str) -> Result<Config> {
    let config: Config =
        toml::from_str(raw).map_err(|e: toml::de::Error| error(raw, e.message(), e.span()))?;
    validate(&config)?;
    Ok(config)
}

pub(crate) fn validate(config: &Config) -> Result<()> {
    config
        .validate()
        .map_err(|reason| WorkpotError::Config(printable(&reason)))?;
    // As every sync does.
    match discovery::build_exclude_set(config) {
        Ok(_) => Ok(()),
        Err(e) => Err(WorkpotError::Config(printable(&reason_of(e)))),
    }
}

fn reason_of(error: WorkpotError) -> String {
    match error {
        WorkpotError::Config(reason) => reason,
        other => other.to_string(),
    }
}

/// The configuration in `content`, or why it must not replace the one that is `in_use`.
///
/// The next sync removes the repos of a watch root that is gone from the configuration, with their
/// tags, notes and pins. So a file that has only lost its watch roots does not count as an edit.
pub(crate) fn usable(content: &Content, in_use: &Config) -> std::result::Result<Config, String> {
    let raw = match content {
        Content::Text(raw) => raw,
        Content::Missing => return Err("the file is missing".into()),
        Content::Unreadable(reason) => return Err(format!("the file cannot be read: {reason}")),
    };
    let config = parse(raw).map_err(reason_of)?;
    let keys: toml::Table = toml::from_str(raw).unwrap_or_default();
    if keys.is_empty() {
        return Err("the file is empty".into());
    }
    if !keys.contains_key(WATCH_ROOTS_KEY) && !in_use.watch_roots.is_empty() {
        return Err(format!(
            "`{WATCH_ROOTS_KEY}` is missing; write `{WATCH_ROOTS_KEY} = []` if you want none"
        ));
    }
    Ok(config)
}

/// An error of the parser for the user, without anything from the file but the names of keys. The
/// parser quotes the line and the value, and there can be a password in them.
pub(crate) fn error(raw: &str, message: &str, span: Option<Range<usize>>) -> WorkpotError {
    let reason = without_values(message);
    WorkpotError::Config(match span {
        Some(span) => {
            let before = raw.as_bytes().iter().take(span.start);
            let line = before.filter(|byte| **byte == b'\n').count() + 1;
            format!("line {line}: {reason}")
        }
        None => reason,
    })
}

fn without_values(message: &str) -> String {
    const WITH_VALUES: &[&str] = &[
        "invalid type: ",
        "invalid value: ",
        "invalid length",
        "unknown variant",
    ];
    let message = message.lines().collect::<Vec<_>>().join(", ");
    let Some(kind) = WITH_VALUES.iter().find(|kind| message.starts_with(*kind)) else {
        return printable(&message);
    };
    let rest = &message[kind.len()..];
    // `string "secret"`, `integer `-5`` or ` `secret``.
    let found = rest.split(['"', '`']).next().unwrap_or_default().trim_end();
    // From the end, because the value can hold these words, too.
    match message.rsplit_once(", expected ") {
        Some((_, expected)) if !found.contains(", expected ") => {
            format!("{kind}{found}, expected {expected}")
        }
        _ => message.split(['"', '`']).next().unwrap_or_default().into(),
    }
}

/// Where to write: not on the link, for whoever keeps the file elsewhere. `None` when there is
/// nothing yet.
fn target(path: &Path) -> Result<Option<PathBuf>> {
    match fs::canonicalize(path) {
        Ok(target) => Ok(Some(target)),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(WorkpotError::Config(format!(
                    "{} is a link to a file that is missing",
                    path.display()
                )));
            }
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// Whether there is a file. Fails for a link that leads nowhere.
pub(crate) fn exists(path: &Path) -> Result<bool> {
    target(path).map(|target| target.is_some())
}

/// Put `text` in the place of `old`, at once and not in parts. Keeps the permissions, and a link
/// stays one. Returns `false`, with nothing changed, when `old` is not there any more.
pub(crate) fn replace(path: &Path, old: &Content, text: &str) -> Result<bool> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = target(path)?;
    let mut draft = Draft::create(existing.as_deref().unwrap_or(path), existing.is_some())?;
    draft.file.write_all(text.as_bytes())?;
    draft.file.sync_all()?;
    // Right before, so that hardly any time is left for an edit that would be lost.
    if read(path) != *old {
        return Ok(false);
    }
    draft.publish()
}

/// The next version of a file, beside it. Only one can be there, so two Workpot processes cannot
/// write at the same time. Goes away when dropped.
struct Draft<'a> {
    file: File,
    path: PathBuf,
    target: &'a Path,
    /// There is nothing to remove any more.
    is_done: bool,
}

impl<'a> Draft<'a> {
    fn create(target: &'a Path, exists: bool) -> Result<Self> {
        let path = draft_path(target);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        if exists {
            // Nobody else may read it before it has the permissions of the file.
            options.mode(0o600);
        }
        let deadline = Instant::now() + 2 * STALE_AFTER;
        let file = loop {
            match options.open(&path) {
                Ok(file) => break file,
                Err(e) if e.kind() == ErrorKind::AlreadyExists && Instant::now() < deadline => {
                    if is_stale(&path) {
                        remove_draft(&path);
                    } else {
                        thread::sleep(RETRY_INTERVAL);
                    }
                }
                Err(e) => return Err(e.into()),
            }
        };
        let draft = Self {
            file,
            path,
            target,
            is_done: false,
        };
        if exists {
            draft
                .file
                .set_permissions(fs::metadata(target)?.permissions())?;
        }
        Ok(draft)
    }

    /// Returns `false` when another process has taken this for one that a crash has left.
    fn publish(mut self) -> Result<bool> {
        if !self.is_there()? {
            self.is_done = true;
            return Ok(false);
        }
        fs::rename(&self.path, self.target)?;
        self.is_done = true;
        Ok(true)
    }

    fn is_there(&self) -> Result<bool> {
        let own = self.file.metadata()?;
        match fs::metadata(&self.path) {
            Ok(found) => Ok((found.dev(), found.ino()) == (own.dev(), own.ino())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Draft<'_> {
    fn drop(&mut self) {
        if !self.is_done {
            remove_draft(&self.path);
        }
    }
}

/// Nobody else has a file of this name.
fn draft_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.workpot-draft"))
}

/// Also when nobody can tell its age: then it is gone, or the clock was set back.
fn is_stale(draft: &Path) -> bool {
    let changed = fs::metadata(draft).and_then(|metadata| metadata.modified());
    changed.map_or(true, |time| {
        time.elapsed().map_or(true, |age| age > STALE_AFTER)
    })
}

fn remove_draft(draft: &Path) {
    match fs::remove_file(draft) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            log::warn!("could not remove {}: {e}", draft.display());
        }
        _ => {}
    }
}

/// Remove what a crash has left between writing and replacing.
pub(crate) fn remove_left_draft(path: &Path) {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let draft = draft_path(&target);
    // Another process may be writing it right now.
    if draft.exists() && is_stale(&draft) {
        remove_draft(&draft);
    }
}

/// Rewrite the file so that it says `config`, and keep everything else in it.
pub(crate) fn save(path: &Path, config: &Config) -> Result<()> {
    validate(config)?;
    let content = read(path);
    let text = match &content {
        Content::Text(raw) => with_changes(raw, &parse(raw)?, config)?,
        Content::Missing => config_doc::render_init_config(config),
        Content::Unreadable(reason) => return Err(WorkpotError::Config(reason.clone())),
    };
    replace_or_fail(path, &content, &text)
}

/// `raw`, which says `before`, with the changes that lead to `after`.
///
/// Fails when the result would say something else, for example because the file has an unusual form.
pub(crate) fn with_changes(raw: &str, before: &Config, after: &Config) -> Result<String> {
    let mut document = config_doc::parse_document(raw)?;
    config_doc::apply_changes(&mut document, before, after);
    let text = like(raw, &document.to_string());
    if parse(&text)? == *after {
        Ok(text)
    } else {
        Err(WorkpotError::Config(
            "cannot make this change in config.toml; please edit the file".into(),
        ))
    }
}

/// `text` with the line ends and the byte order mark of `raw`, which the document does not keep.
pub(crate) fn like(raw: &str, text: &str) -> String {
    const MARK: char = '\u{feff}';
    let lines = raw.matches('\n').count();
    let mut text = text.replace("\r\n", "\n");
    if lines > 0 && raw.matches("\r\n").count() == lines {
        text = text.replace('\n', "\r\n");
    }
    if raw.starts_with(MARK) && !text.starts_with(MARK) {
        text.insert(0, MARK);
    }
    text
}

pub(crate) fn replace_or_fail(path: &Path, old: &Content, text: &str) -> Result<()> {
    if replace(path, old, text)? {
        Ok(())
    } else {
        Err(keeps_changing())
    }
}

pub(crate) fn keeps_changing() -> WorkpotError {
    WorkpotError::Config(
        "nothing was changed, because something else is writing config.toml; try again".into(),
    )
}
