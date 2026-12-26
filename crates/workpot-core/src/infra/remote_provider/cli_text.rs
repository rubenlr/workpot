//! Error texts of `gh` and `glab`, made safe for the log, the catalog and API answers.

use crate::infra::unattended::printable;

const MASK: &str = "***";

/// Enough for a reason. A host can answer with a whole web page.
const MAX_CHARS: usize = 1000;

/// What is looked at. Some of the searches below take much longer for a longer text.
const MAX_INPUT_BYTES: usize = 16 * 1024;

/// `text` without passwords, tokens and control characters, and not longer than a reason has to be.
pub(crate) fn safe_text(text: &str) -> String {
    // Cut at the end: half a token could not be recognized.
    let unbroken = join_broken_words(&printable(start_of(text)));
    let safe = redact_tokens(&printable(&unbroken));
    match safe.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{} [...]", &safe[..end]),
        None => safe,
    }
}

/// Whole words only: half a password in a URL could not be recognized.
fn start_of(text: &str) -> &str {
    if text.len() <= MAX_INPUT_BYTES {
        return text;
    }
    let start = &text[..text.floor_char_boundary(MAX_INPUT_BYTES)];
    let end = start.rfind(char::is_whitespace).unwrap_or(0);
    &start[..end]
}

/// `glab` breaks long lines and fills them up with spaces. It breaks after a hyphen as well, which
/// many tokens have, and inside of a word that is longer than a line.
fn join_broken_words(text: &str) -> String {
    let mut lines = text.split('\n').map(str::trim_end);
    let mut joined = lines.next().unwrap_or_default().to_string();
    for line in lines {
        if ends_in_broken_word(&joined) {
            joined.push_str(line.trim_start());
        } else {
            joined.push('\n');
            joined.push_str(line);
        }
    }
    joined
}

fn ends_in_broken_word(text: &str) -> bool {
    // Shorter than any line of `glab`. A line that is joined by mistake does no harm.
    const LONG: usize = 40;
    let last_word = text.rsplit(char::is_whitespace).next().unwrap_or(text);
    let can_go_on = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '+' | '=');
    last_word.ends_with('-') || (last_word.len() >= LONG && last_word.ends_with(can_go_on))
}

/// Replace what looks like a token, and the values that belong to a name such as `access_token`.
/// Rather too much than too little.
fn redact_tokens(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(is_word_char) {
        redacted.push_str(&rest[..start]);
        rest = &rest[start..];
        let (word, after) = rest.split_at(end_where(rest, |c| !is_word_char(c)));
        rest = after;
        if let Some(token) = token_start(word) {
            redacted.push_str(&word[..token]);
            redacted.push_str(MASK);
            continue;
        }
        let is_quoted = redacted.ends_with(is_quote);
        redacted.push_str(word);
        if let Some((separator, value)) = secret_after(word, is_quoted, after) {
            redacted.push_str(separator);
            redacted.push_str(MASK);
            rest = &after[separator.len() + value.len()..];
        }
    }
    redacted.push_str(rest);
    redacted
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'')
}

fn end_where(text: &str, is_end: impl Fn(char) -> bool) -> usize {
    text.find(is_end).unwrap_or(text.len())
}

/// Where a token begins in `word`. Not always at its start: `%3D` or `\n` can be before it.
fn token_start(word: &str) -> Option<usize> {
    const PREFIXES: [&str; 20] = [
        "glpat-",
        "gloas-",
        "gldt-",
        "glrt-",
        "glrtr-",
        "glcbt-",
        "glptt-",
        "glft-",
        "glimt-",
        "glagent-",
        "glsoat-",
        "glffct-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "GR1348941",
        // A JSON web token.
        "eyJ",
    ];
    // Tokens of an OAuth login on GitLab have 64 of them, old ones of GitHub 40.
    const HEX_DIGITS: usize = 40;
    if word.len() >= HEX_DIGITS && word.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(0);
    }
    PREFIXES.iter().filter_map(|prefix| word.find(prefix)).min()
}

/// The separator and the value after `name`, when that is a secret.
fn secret_after<'a>(name: &str, is_quoted: bool, after: &'a str) -> Option<(&'a str, &'a str)> {
    let name = name.to_ascii_lowercase();
    let (separator, value) = after.split_at(separator_end(after));
    let is_assigned = separator.contains([':', '=', '%']);
    let is_secret = match name.as_str() {
        "bearer" | "basic" => {
            !separator.is_empty() && separator.trim().is_empty() && !is_plain_word(value)
        }
        // `cannot fetch token: 429 Too Many Requests` has to stay readable.
        "token" => is_assigned && (is_quoted || separator.starts_with(['=', '%'])),
        _ => is_assigned && names_a_secret(&name),
    };
    if !is_secret {
        return None;
    }
    let end = if name.ends_with("cookie") {
        // One header can have several.
        end_where(value, |c| c == '\n')
    } else if name == "authorization" {
        // `Bearer` or `token`, and then the secret.
        let scheme = value_end(separator, value);
        let gap = end_where(&value[scheme..], |c| !c.is_whitespace());
        let secret = &value[scheme + gap..];
        scheme + gap + value_end(separator, secret)
    } else {
        value_end(separator, value)
    };
    (end > 0).then(|| (separator, &value[..end]))
}

fn names_a_secret(name: &str) -> bool {
    const ENDINGS: [&str; 9] = [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "cookie",
        "_session",
        "authorization",
    ];
    ENDINGS.iter().any(|ending| name.ends_with(ending))
}

fn separator_end(after: &str) -> usize {
    const ENCODED_EQUALS_SIGN: &str = "%3d";
    let is_encoded = after
        .get(..ENCODED_EQUALS_SIGN.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(ENCODED_EQUALS_SIGN));
    if is_encoded {
        return ENCODED_EQUALS_SIGN.len();
    }
    end_where(after, |c| {
        !(is_quote(c) || c.is_whitespace() || matches!(c, ':' | '=' | '\\'))
    })
}

/// A value in quotes ends with the same quote, any other one at a space.
fn value_end(separator: &str, value: &str) -> usize {
    let Some(quote) = separator.chars().next_back().filter(|c| is_quote(*c)) else {
        return end_where(value, |c| c.is_whitespace() || is_quote(c) || c == '&');
    };
    // In JSON inside of a string, the quotes around the value are escaped themselves.
    let can_escape = !separator.contains('\\');
    let mut is_escaped = false;
    for (at, c) in value.char_indices() {
        if c == quote && !is_escaped {
            return at;
        }
        is_escaped = can_escape && c == '\\' && !is_escaped;
    }
    value.len()
}

/// As in `Basic: Access denied` or `bearer token expired`.
fn is_plain_word(value: &str) -> bool {
    const LONGEST: usize = 15;
    let word = &value[..end_where(value, char::is_whitespace)];
    word.len() <= LONGEST
        && word
            .chars()
            .enumerate()
            .all(|(at, c)| c.is_ascii_lowercase() || (at == 0 && c.is_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_passwords_are_masked_and_the_reason_stays() {
        let hex = "0123456789abcdef".repeat(4);
        for (text, expected) in [
            ("glab: 500 (glpat-AbC_12-x)", "glab: 500 (***)"),
            ("token gho_abc123 expired", "token *** expired"),
            (&format!("token {hex} revoked"), "token *** revoked"),
            ("jwt eyJhbGciOi.eyJzdWIi.c2ln", "jwt ***"),
            ("code%3Dgho_abc x", "code%3D*** x"),
            (r"a\nglpat-abc x", r"a\n*** x"),
            ("sent Bearer ab/c+d== twice", "sent Bearer *** twice"),
            (
                "sent Basic\n  dXNlcjpwdw== twice",
                "sent Basic\n  *** twice",
            ),
            (
                "Authorization: Bearer abc failed",
                "Authorization: *** failed",
            ),
            (
                "Authorization: token abc failed",
                "Authorization: *** failed",
            ),
            (r#"{"Authorization":"abc"}"#, r#"{"Authorization":"***"}"#),
            ("PRIVATE-TOKEN: abc x", "PRIVATE-TOKEN: *** x"),
            (
                r#"{"access_token":"a b","refresh_token": "c","expires_in":7}"#,
                r#"{"access_token":"***","refresh_token": "***","expires_in":7}"#,
            ),
            (
                r#"{"token":"abc","accessToken":"abc"}"#,
                r#"{"token":"***","accessToken":"***"}"#,
            ),
            (
                r#"{"access_token":"a\"b","x":1}"#,
                r#"{"access_token":"***","x":1}"#,
            ),
            (
                r#"{\"client_secret\":\"abc\",\"x\":1}"#,
                r#"{\"client_secret\":\"***",\"x\":1}"#,
            ),
            (
                "body refresh_token=abc&grant_type=x",
                "body refresh_token=***&grant_type=x",
            ),
            ("client_secret%3Dabc x", "client_secret%3D*** x"),
            ("password=ab,cd token=ef x", "password=*** token=*** x"),
            ("Set-Cookie: a=b; c=d\nnext", "Set-Cookie: ***\nnext"),
            ("_gitlab_session=abc x", "_gitlab_session=*** x"),
            (
                "https://me:s3cret@git.example.com/a?private_token=x failed",
                "https://***@git.example.com/a?private_token=*** failed",
            ),
        ] {
            assert_eq!(safe_text(text), expected);
        }
    }

    /// As `glab` prints it when a line gets too long.
    #[test]
    fn secrets_are_found_across_broken_lines() {
        let long = format!("jwt\n  eyJ{}\n  s3cret was revoked", "x".repeat(100));
        for text in [
            &long,
            "The token glpat-      \n  s3cret was revoked",
            "https://me:pass-   \n  s3cret@git.example.com was revoked",
            "The token glpat-\n  s3cret was revoked",
            "The token glpat-abc-\n  s3cret was revoked",
            "no refresh_token:\n  s3cret was revoked",
            "\"refresh_token\":\n  \"s3cret\" was revoked",
            "https://me:pass-\n  s3cret@git.example.com was revoked",
            "Authorization: Bearer\n  s3cret was revoked",
        ] {
            let safe = safe_text(text);
            assert!(!safe.contains("s3cret"), "{safe}");
            assert!(safe.ends_with("was revoked"), "{safe}");
        }
    }

    #[test]
    fn harmless_texts_are_not_changed() {
        for text in [
            "",
            "Post \"https://git.example.com/oauth/token\": dial tcp: lookup git.example.com: no such host",
            "oauth2: cannot fetch token: 429 Too Many Requests\nResponse: Retry later",
            "the password is wrong",
            "HTTP Basic: Access denied",
            "bearer token expired",
            "session: expired",
            "projects/acme%2Fplatform%2Fapi: größer = 1",
        ] {
            assert_eq!(safe_text(text), text);
        }
    }

    #[test]
    fn long_text_is_cut_after_it_was_made_safe() {
        let page = format!("{} glpat-secret", "ä".repeat(MAX_CHARS - 5));
        assert!(safe_text(&page).ends_with(" ***"));
        let long = safe_text(&"x".repeat(5000));
        assert_eq!(long, format!("{} [...]", "x".repeat(MAX_CHARS)));
    }

    #[test]
    fn only_whole_words_from_the_start_of_a_huge_text_are_read() {
        let huge = format!(
            "ä {}https://me:s3cret@host",
            "x".repeat(MAX_INPUT_BYTES - 20)
        );
        assert_eq!(start_of(&huge), "ä");
        assert_eq!(start_of(&"ä".repeat(MAX_INPUT_BYTES)), "");
        assert_eq!(safe_text(&"a/".repeat(4_000_000)), "");
    }
}
