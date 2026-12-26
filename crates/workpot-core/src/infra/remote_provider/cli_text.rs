//! Error texts of `gh` and `glab`, made safe for the log, the catalog and API answers.

use crate::infra::unattended::printable;

const MASK: &str = "***";

/// Enough for a reason. A host can answer with a whole web page.
const MAX_CHARS: usize = 1000;

/// `text` without passwords, tokens and control characters, and not longer than a reason has to be.
pub(crate) fn safe_text(text: &str) -> String {
    // Cut at the end: half a token could not be recognized.
    let safe = redact_tokens(&printable(text));
    match safe.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{} [...]", &safe[..end]),
        None => safe,
    }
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
        if looks_like_token(word) {
            redacted.push_str(MASK);
            continue;
        }
        redacted.push_str(word);
        if let Some((separator, value)) = secret_after(word, after) {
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

fn end_where(text: &str, is_end: impl Fn(char) -> bool) -> usize {
    text.find(is_end).unwrap_or(text.len())
}

fn looks_like_token(word: &str) -> bool {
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
    PREFIXES.iter().any(|prefix| word.starts_with(prefix))
        || (word.len() >= HEX_DIGITS && word.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The separator and the value after `name`, when that is a secret. `token` alone is no such name:
/// `cannot fetch token: 429 Too Many Requests` has to stay readable.
fn secret_after<'a>(name: &str, after: &'a str) -> Option<(&'a str, &'a str)> {
    const FIELDS: [&str; 9] = [
        "_token", "-token", "secret", "password", "passwd", "api_key", "apikey", "cookie",
        "session",
    ];
    const SCHEMES: [&str; 2] = ["bearer", "basic"];
    let is_quote = |c: char| matches!(c, '"' | '\'');
    let name = name.to_ascii_lowercase();
    let separator_end = end_where(after, |c| {
        !(is_quote(c) || matches!(c, ' ' | '\t' | ':' | '=' | '\\'))
    });
    let (separator, value) = after.split_at(separator_end);
    let is_secret = if SCHEMES.contains(&name.as_str()) {
        !separator.is_empty()
    } else {
        separator.contains([':', '=']) && FIELDS.iter().any(|field| name.ends_with(field))
    };
    if !is_secret {
        return None;
    }
    let quote = separator.chars().next_back().filter(|c| is_quote(*c));
    let value_end = end_where(value, |c| match quote {
        Some(quote) => c == quote || c == '\n',
        None => c.is_whitespace() || is_quote(c) || matches!(c, ',' | ';' | '&' | '}' | ')'),
    });
    (value_end > 0).then(|| (separator, &value[..value_end]))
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
            (
                "Authorization: Bearer ab/c+d== sent",
                "Authorization: Bearer *** sent",
            ),
            ("PRIVATE-TOKEN: abc, x", "PRIVATE-TOKEN: ***, x"),
            (
                r#"{"access_token":"a b","refresh_token": "c","expires_in":7}"#,
                r#"{"access_token":"***","refresh_token": "***","expires_in":7}"#,
            ),
            (
                r#"{\"client_secret\":\"abc\",\"x\":1}"#,
                r#"{\"client_secret\":\"***",\"x\":1}"#,
            ),
            (
                "body refresh_token=abc&grant_type=x",
                "body refresh_token=***&grant_type=x",
            ),
            (
                "https://me:s3cret@git.example.com/a?private_token=x failed",
                "https://***@git.example.com/a?private_token=*** failed",
            ),
        ] {
            assert_eq!(safe_text(text), expected);
        }
    }

    #[test]
    fn harmless_texts_are_not_changed() {
        for text in [
            "",
            "Post \"https://git.example.com/oauth/token\": dial tcp: lookup git.example.com: no such host",
            "oauth2: cannot fetch token: 429 Too Many Requests\nResponse: Retry later",
            "the password is wrong",
            "projects/acme%2Fplatform%2Fapi: größer = 1",
        ] {
            assert_eq!(safe_text(text), text);
        }
    }

    #[test]
    fn long_text_is_cut_after_it_was_made_safe() {
        let page = format!("{} glpat-secret", "ä".repeat(MAX_CHARS - 5));
        let safe = safe_text(&page);
        assert!(
            safe.ends_with(" *** [...]") || safe.ends_with(" ***"),
            "{safe}"
        );
        assert!(safe_text(&"x".repeat(5000)).len() < 1010);
    }
}
