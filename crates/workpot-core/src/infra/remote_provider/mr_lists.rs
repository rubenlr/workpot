//! Reads the lists of open merge requests page by page. What differs between the hosts is in a
//! [`Dialect`].

use super::RemoteError;
use super::graphql::{Answer, Variable};
use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    MergeRequestInfo, MergeRequestState, OpenMergeRequests, ReviewState, Roles,
};
use serde_json::Value;
use std::collections::BTreeMap;

const PAGE_SIZE: u32 = 50;

/// Limits what one poll reads. Beyond it, the answer is marked as incomplete.
const MAX_PAGES: usize = 10;

/// Approvers and reviewers that are read of one merge request.
pub(super) const MAX_PEOPLE: u32 = 20;

/// Sends a query with its variables to the host.
pub(super) type Ask<'a> = &'a dyn Fn(&str, &[Variable<'_>]) -> Result<Answer, RemoteError>;

/// What a host calls things.
pub(super) trait Dialect {
    fn query(&self) -> &'static ListQuery;

    fn logged_in_user(&self, answer: &Answer) -> Result<String, RemoteError>;

    /// The object that has the lists.
    fn lists<'a>(&self, data: &'a Value) -> &'a Value;

    /// `None` when something is missing that every merge request has.
    fn read(&self, node: &Value, context: &Context<'_>) -> Option<MergeRequestInfo>;
}

pub(super) struct ListQuery {
    /// Every one of the optional fields has a line of its own, see [`without_fields`]. The
    /// variables are `$first`, `$people` and the two of each list.
    pub text: &'static str,
    /// Fields that not every version and edition of the host has. It rejects the whole query for
    /// one that it does not know, so the query is repeated without it.
    pub optional_fields: &'static [&'static str],
    pub lists: &'static [ListSpec],
}

/// One of the lists of a query, each with pages of its own.
pub(super) struct ListSpec {
    pub field: &'static str,
    pub include_variable: &'static str,
    pub cursor_variable: &'static str,
    pub roles: Roles,
}

/// Where a merge request was found.
pub(super) struct Context<'a> {
    pub host: &'a RemoteHost,
    pub user: &'a str,
    pub list: &'a ListSpec,
    /// The host reported an error that can be about this one, so a null can mean that a value
    /// could not be read.
    pub is_partial: bool,
}

struct List {
    spec: &'static ListSpec,
    cursor: Option<String>,
    has_more: bool,
    entries: u64,
    /// The highest count of any page. When it goes down between two pages, the later entries move
    /// up, and one can be missed.
    count: u64,
}

/// What has been read so far.
#[derive(Default)]
struct Found {
    by_project_and_number: BTreeMap<(String, u64), MergeRequestInfo>,
    incomplete: Option<String>,
}

impl Found {
    fn add(&mut self, merge_request: MergeRequestInfo) {
        // The index of a search can be behind.
        if matches!(
            merge_request.state,
            MergeRequestState::Merged | MergeRequestState::Closed
        ) {
            return;
        }
        let project = merge_request.target_project.path.clone();
        self.by_project_and_number
            .entry((project, merge_request.number))
            .and_modify(|known| {
                known.roles = known.roles.and(merge_request.roles);
                // On GitHub, only one of the lists tells that a team of the user was asked.
                if is_missing(merge_request.own_review.as_ref()) {
                    known.own_review = merge_request.own_review.clone();
                }
            })
            .or_insert(merge_request);
    }

    /// The first reason is kept.
    fn is_missing(&mut self, reason: impl Into<String>) {
        self.incomplete.get_or_insert_with(|| reason.into());
    }
}

fn is_missing(review: Option<&ReviewState>) -> bool {
    matches!(review, Some(ReviewState::Unreviewed | ReviewState::Started))
}

pub(super) fn open_merge_requests<D: Dialect>(
    dialect: &D,
    host: &RemoteHost,
    ask: Ask<'_>,
) -> Result<OpenMergeRequests, RemoteError> {
    let query = dialect.query();
    let mut lists: Vec<List> = query.lists.iter().map(List::new).collect();
    let mut found = Found::default();
    let mut omitted = Vec::new();
    let mut user = String::new();
    for _ in 0..MAX_PAGES {
        let answer = ask_for_page(query, ask, &lists, &mut omitted)?;
        user = dialect.logged_in_user(&answer)?;
        if !answer.errors.is_empty() {
            found.is_missing(format!("the host reported errors: {}", answer.reason()));
        }
        for list in lists.iter_mut().filter(|list| list.has_more) {
            let page = &dialect.lists(&answer.data)[list.spec.field];
            let context = |index| Context {
                host,
                user: &user,
                list: list.spec,
                is_partial: answer.has_error_in(list.spec.field, index),
            };
            let entries = read_nodes(dialect, page, context, &mut found);
            list.entries += entries;
            list.go_to_next_page(page, &mut found);
        }
        if lists.iter().all(|list| !list.has_more) {
            break;
        }
    }
    if lists.iter().any(|list| list.has_more) {
        let most = MAX_PAGES * PAGE_SIZE as usize;
        found.is_missing(format!("a list has more than {most} merge requests"));
    }
    Ok(OpenMergeRequests {
        user,
        merge_requests: found.by_project_and_number.into_values().collect(),
        incomplete: found.incomplete,
    })
}

/// Gives the number of entries.
fn read_nodes<'a, D: Dialect>(
    dialect: &D,
    page: &Value,
    context_of: impl Fn(usize) -> Context<'a>,
    found: &mut Found,
) -> u64 {
    let Some(nodes) = page["nodes"].as_array() else {
        found.is_missing("a list of merge requests is missing");
        return 0;
    };
    for (index, node) in nodes.iter().enumerate() {
        match dialect.read(node, &context_of(index)) {
            Some(merge_request) => found.add(merge_request),
            None => found.is_missing("a merge request could not be read"),
        }
    }
    nodes.len() as u64
}

/// Ask for the next page of every list that has one. Adds fields that the host does not know to
/// `omitted`, for the pages to come.
fn ask_for_page(
    query: &ListQuery,
    ask: Ask<'_>,
    lists: &[List],
    omitted: &mut Vec<String>,
) -> Result<Answer, RemoteError> {
    let mut variables = vec![
        Variable::Number("first", PAGE_SIZE),
        Variable::Number("people", MAX_PEOPLE),
    ];
    for list in lists {
        variables.push(Variable::Flag(list.spec.include_variable, list.has_more));
        if let Some(cursor) = &list.cursor {
            variables.push(Variable::Text(list.spec.cursor_variable, cursor));
        }
    }
    loop {
        let answer = ask(&without_fields(query.text, omitted), &variables)?;
        if answer.unknown_fields.is_empty() {
            return Ok(answer);
        }
        let known = omitted.len();
        for field in &answer.unknown_fields {
            if query.optional_fields.contains(&field.as_str()) && !omitted.contains(field) {
                omitted.push(field.clone());
            }
        }
        if omitted.len() == known {
            return Err(RemoteError::Failed(answer.reason()));
        }
        log::debug!("the host does not know the fields {omitted:?}");
    }
}

/// `query` without the lines that have one of `fields`.
pub(super) fn without_fields(query: &str, fields: &[String]) -> String {
    let has_field = |line: &str| {
        line.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| fields.iter().any(|field| field == word))
    };
    let lines: Vec<&str> = query.lines().filter(|line| !has_field(line)).collect();
    lines.join("\n")
}

impl List {
    fn new(spec: &'static ListSpec) -> Self {
        Self {
            spec,
            cursor: None,
            has_more: true,
            entries: 0,
            count: 0,
        }
    }

    fn go_to_next_page(&mut self, page: &Value, found: &mut Found) {
        // Only the searches of GitHub have one. They give at most 1000 results.
        self.count = self.count.max(page["issueCount"].as_u64().unwrap_or(0));
        let info = &page["pageInfo"];
        let next = text(info, "endCursor");
        match info["hasNextPage"].as_bool() {
            Some(true) if next.is_some() && next != self.cursor => self.cursor = next,
            Some(false) => {
                self.has_more = false;
                self.compare_with_count(found);
            }
            _ => {
                self.has_more = false;
                found.is_missing(format!("{} has no usable next page", self.spec.field));
            }
        }
    }

    fn compare_with_count(&self, found: &mut Found) {
        if self.count > self.entries {
            let (field, entries, count) = (self.spec.field, self.entries, self.count);
            found.is_missing(format!("{field} gave {entries} of {count} results"));
        }
    }
}

pub(super) fn text(node: &Value, key: &str) -> Option<String> {
    super::str_field(node, key)
}

pub(super) fn time(node: &Value, key: &str) -> Option<i64> {
    let raw = text(node, key)?;
    match raw.parse::<jiff::Timestamp>() {
        Ok(time) => Some(time.as_second()),
        Err(e) => {
            log::warn!("the host sent a time for {key} that cannot be read: {e}");
            None
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// `more_words` has the fields whose line has more than one word.
    pub(in super::super) fn check_optional_fields(query: &ListQuery, more_words: &[(&str, usize)]) {
        let count_words = |text: &str| {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .count()
        };
        for field in query.optional_fields {
            let shorter = without_fields(query.text, &[field.to_string()]);
            let expected = more_words.iter().find(|(name, _)| name == field);
            assert_eq!(
                count_words(query.text) - count_words(&shorter),
                expected.map_or(1, |(_, words)| *words),
                "{field}"
            );
            let count = |c| shorter.matches(c).count();
            assert_eq!(count('{'), count('}'), "{field}");
        }
    }
}
