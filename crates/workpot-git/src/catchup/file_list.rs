//! The files that a message names: by folder when they are few, as totals when they are many.

use crate::unattended::printable_line;
use std::fmt::Write;

/// More files than this are only counted.
pub(super) const NAMED: usize = 10;

/// A folder with more parts than this loses its middle.
const FOLDER_PARTS: usize = 3;

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const PLAIN: &str = "\x1b[m";

/// What `git diff` counts between the last commit and the work tree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffTotals {
    pub files: usize,
    pub added_files: usize,
    pub removed_files: usize,
    pub added_lines: u64,
    pub removed_lines: u64,
}

/// The lines under the head of a message, each after a line break and `indent` spaces. `totals`
/// stand for the names when there are too many; `color` colours them as git does.
pub(super) fn file_list<T: AsRef<str>>(
    paths: &[T],
    totals: Option<&DiffTotals>,
    indent: usize,
    color: bool,
) -> String {
    let pad = " ".repeat(indent);
    if paths.len() > NAMED {
        let counted = totals.map_or_else(
            || format!("{} files", paths.len()),
            |totals| counted(totals, color),
        );
        return format!("\n{pad}{counted}");
    }
    let mut files: Vec<(&str, &str)> = paths
        .iter()
        .map(|path| {
            path.as_ref()
                .rsplit_once('/')
                .unwrap_or(("", path.as_ref()))
        })
        .collect();
    files.sort_unstable();
    let mut listed = String::new();
    let mut folder = "";
    for (in_folder, name) in files {
        if in_folder != folder {
            folder = in_folder;
            let _infallible = write!(listed, "\n{pad}{}/", shortened(folder));
        }
        let deeper = if folder.is_empty() { "" } else { "  " };
        let _infallible = write!(listed, "\n{pad}{deeper}{}", printable_line(name));
    }
    listed
}

fn shortened(folder: &str) -> String {
    let parts: Vec<&str> = folder.split('/').collect();
    let shown = match parts.as_slice() {
        [first, second, .., last] if parts.len() > FOLDER_PARTS => {
            format!("{first}/{second}/…/{last}")
        }
        _ => folder.to_string(),
    };
    printable_line(&shown)
}

fn counted(totals: &DiffTotals, color: bool) -> String {
    let paint = |code: &str, text: String| {
        if color {
            format!("{code}{text}{PLAIN}")
        } else {
            text
        }
    };
    let changed = totals
        .files
        .saturating_sub(totals.added_files)
        .saturating_sub(totals.removed_files);
    format!(
        "{} files: {}, {}, {changed} changed; {} {} lines",
        totals.files,
        paint(GREEN, format!("{} added", totals.added_files)),
        paint(RED, format!("{} removed", totals.removed_files)),
        paint(GREEN, format!("+{}", totals.added_lines)),
        paint(RED, format!("-{}", totals.removed_lines)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(count: usize) -> Vec<String> {
        (0..count).map(|n| format!("f{n:02}")).collect()
    }

    const TOTALS: DiffTotals = DiffTotals {
        files: 11,
        added_files: 2,
        removed_files: 3,
        added_lines: 40,
        removed_lines: 5,
    };

    #[test]
    fn root_files_come_first_and_the_rest_by_folder() {
        let paths = ["src/b.rs", "z", "app/x", "src/a.rs", "a"];

        assert_eq!(
            file_list(&paths, None, 2, false),
            "\n  a\n  z\n  app/\n    x\n  src/\n    a.rs\n    b.rs"
        );
    }

    #[test]
    fn only_a_folder_of_more_than_three_parts_loses_its_middle() {
        assert_eq!(file_list(&["a/b/c/f"], None, 2, false), "\n  a/b/c/\n    f");
        assert_eq!(
            file_list(&["a/b/c/d/f"], None, 2, false),
            "\n  a/b/…/d/\n    f"
        );
    }

    #[test]
    fn folders_that_look_alike_once_shortened_stay_apart() {
        assert_eq!(
            file_list(&["a/b/x/d/one", "a/b/y/d/two"], None, 2, false),
            "\n  a/b/…/d/\n    one\n  a/b/…/d/\n    two"
        );
    }

    #[test]
    fn up_to_ten_files_are_named_and_more_are_counted() {
        let ten = file_list(&numbered(10), Some(&TOTALS), 2, false);
        assert_eq!(ten.lines().count(), 11, "{ten}");
        assert!(ten.ends_with("\n  f09"), "{ten}");

        assert_eq!(file_list(&numbered(11), None, 4, false), "\n    11 files");
        assert_eq!(
            file_list(&numbered(11), Some(&TOTALS), 2, false),
            "\n  11 files: 2 added, 3 removed, 6 changed; +40 -5 lines"
        );
    }

    #[test]
    fn added_is_green_and_removed_is_red() {
        assert_eq!(
            file_list(&numbered(11), Some(&TOTALS), 2, true),
            "\n  11 files: \x1b[32m2 added\x1b[m, \x1b[31m3 removed\x1b[m, 6 changed; \
             \x1b[32m+40\x1b[m \x1b[31m-5\x1b[m lines"
        );
    }

    #[test]
    fn a_name_cannot_fake_a_line_or_colour_the_terminal() {
        assert_eq!(
            file_list(&["d\nx/a\n  b\x1b[31m"], None, 2, true),
            "\n  d x/\n    a b"
        );
    }
}
