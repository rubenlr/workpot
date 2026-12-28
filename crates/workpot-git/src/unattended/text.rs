//! Text of a program or of other people, made safe to show and to log.

/// Text of a program or of other people for the terminal and the log: no escape sequences, nothing
/// that changes the order in which characters are shown, and no passwords.
pub fn printable(text: &str) -> String {
    let plain: String = strip_ansi(text)
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .filter(|c| !is_invisible(*c))
        .collect();
    redact_urls(plain.trim())
}

/// [`printable`] text without line breaks, tabs and gaps, for a cell of a table.
pub fn printable_line(text: &str) -> String {
    let words: Vec<String> = printable(text)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    words.join(" ")
}

/// A branch or ref name for the terminal. Unlike [`printable_line`], which drops what would
/// mislead, this writes each such character as `\u{202e}`: two names never look alike, and what is
/// shown never names another branch. Git allows no `\` in a name.
#[must_use]
pub fn shown_name(name: &str) -> String {
    let mut shown = String::with_capacity(name.len());
    let mut after_ascii = true;
    for c in name.chars() {
        let hidden = c.is_control() || c.is_whitespace() || is_invisible(c) || is_blank(c);
        if hidden || (after_ascii && is_modifier(c)) {
            shown.extend(c.escape_unicode());
        } else {
            shown.push(c);
        }
        // What was written out is shown as ASCII.
        after_ascii = hidden || c.is_ascii();
    }
    shown
}

/// Invisible characters that let a text look like another one, see Unicode TR36: those that
/// change the order, and those that take no room. Right-to-left scripts and emoji work without
/// them; the joiners `U+200C` and `U+200D`, which both need, stay.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Characters that show as nothing, or as a gap, but that [`printable`] keeps.
fn is_blank(c: char) -> bool {
    matches!(
        c,
        '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FFA0}'
    )
}

/// Joiners and variation selectors: they change the character before them, and after ASCII
/// there is nothing that they could change.
fn is_modifier(c: char) -> bool {
    matches!(
        c,
        '\u{180B}'..='\u{180D}'
            | '\u{180F}'
            | '\u{200C}'
            | '\u{200D}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Strip ANSI escape sequences from terminal output.
fn strip_ansi(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            skip_ansi_sequence(&mut chars);
            continue;
        }
        result.push(c);
    }
    result
}

fn skip_ansi_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    if chars.next() == Some('[') {
        while let Some(&next) = chars.peek() {
            chars.next();
            if next.is_ascii_alphabetic() || next == '@' || next == '`' {
                break;
            }
        }
    }
}

/// Replace what may be a password or a token in every URL: the user part, and parameters whose
/// name says so. Rather too much than too little.
pub(crate) fn redact_urls(text: &str) -> String {
    const SCHEME_END: &str = "://";
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(SCHEME_END) {
        let (before, after) = rest.split_at(at + SCHEME_END.len());
        redacted.push_str(before);
        let word = after.split(char::is_whitespace).next().unwrap_or(after);
        // Another URL can follow without a space.
        let end = word.find(SCHEME_END).unwrap_or(word.len());
        let (url, others) = after.split_at(end);
        let url = match user_part_end(url) {
            // `ssh://git@host` names an account and no secret.
            Some(end) if before.ends_with("ssh://") && !url[..end].contains(':') => url.to_string(),
            Some(end) => format!("***{}", &url[end..]),
            None => url.to_string(),
        };
        redacted.push_str(&redact_parameters(&url));
        rest = others;
    }
    redacted.push_str(rest);
    redacted
}

/// Where the `@` after the user part is, in a URL without its scheme.
fn user_part_end(url: &str) -> Option<usize> {
    let authority = url.split('/').next().unwrap_or(url);
    // `me:pa/ss@host` is no valid URL, but somebody who forgot to encode the password has it.
    let has_password = authority.contains(':');
    authority
        .rfind('@')
        .or_else(|| url.rfind('@').filter(|_| has_password))
}

fn redact_parameters(url: &str) -> String {
    const SECRETS: [&str; 7] = [
        "token",
        "passw",
        "secret",
        "key",
        "sig",
        "auth",
        "credential",
    ];
    let Some((address, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let redact = |parameter: &str| match parameter.split_once('=') {
        Some((name, _)) if SECRETS.iter().any(|s| name.to_lowercase().contains(s)) => {
            format!("{name}=***")
        }
        _ => parameter.to_string(),
    };
    let query: Vec<String> = query.split('&').map(redact).collect();
    format!("{address}?{}", query.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_their_user_part_wherever_they_are() {
        for (text, expected) in [
            (
                "failed to push to 'https://me:s3cret@git.example.com/a.git'",
                "failed to push to 'https://***@git.example.com/a.git'",
            ),
            (
                "https://t0ken@git.example.com",
                "https://***@git.example.com",
            ),
            ("ssh://git@git.example.com/a", "ssh://git@git.example.com/a"),
            (
                "ssh://me:pw@git.example.com/a",
                "ssh://***@git.example.com/a",
            ),
            (
                "https://a:b@c@host/x https://d:e@f",
                "https://***@host/x https://***@f",
            ),
            ("https://a:b?c#d@host/x", "https://***@host/x"),
            ("https://git.example.com/a@b", "https://git.example.com/a@b"),
            (
                "https://git.example.com mail a@b",
                "https://git.example.com mail a@b",
            ),
            (
                "to 'https://me:s3c/r@t@git.example.com/a.git'",
                "to 'https://***@git.example.com/a.git'",
            ),
            (
                "https://git.example.com:8443/a",
                "https://git.example.com:8443/a",
            ),
            (
                "https://h/a?private_token=s3cret&b=1&API_KEY=x&passwd=y c",
                "https://h/a?private_token=***&b=1&API_KEY=***&passwd=*** c",
            ),
            ("https://a:b@c,https://d:e@f", "https://***@c,https://***@f"),
            ("https://h/new?branch=main", "https://h/new?branch=main"),
            ("no url, a@b", "no url, a@b"),
            ("ends with https://", "ends with https://"),
        ] {
            assert_eq!(redact_urls(text), expected);
        }
    }

    #[test]
    fn printed_text_has_no_control_characters() {
        assert_eq!(
            printable("\x1b[31mred\x1b[m\r\n5%\r10%\x07\n\tend\n"),
            "red\n\n5%\n10%\n\tend"
        );
        // A color inside must not hide the URL.
        assert_eq!(printable("https:\x1b[1m//a:b@host"), "https://***@host");
    }

    #[test]
    fn printable_text_cannot_fool_the_reader() {
        let hostile =
            "\u{1b}[2Ja\u{202e}b\u{2066}c\u{200f}\u{7}\r\n  https://me:pw@host/x\t\u{1b}]0;t\u{7}d";
        assert_eq!(printable_line(hostile), "abc https://***@host/x 0;td");
        assert_eq!(printable("one\r\ntwo\tthree").matches('\n').count(), 2);
        assert_eq!(
            printable_line("fe\u{200b}a\u{2060}t\u{feff}\u{e0041}"),
            "feat"
        );
        assert_eq!(shown_name("feat/x"), "feat/x");
        assert_eq!(
            shown_name("fe\u{200b}at\u{a0}\u{202e}"),
            "fe\\u{200b}at\\u{a0}\\u{202e}"
        );
        assert_eq!(
            shown_name("fe\u{200c}at\u{3164}\u{fe0f}"),
            "fe\\u{200c}at\\u{3164}\\u{fe0f}"
        );
        for name in ["می\u{200c}خوام", "👩\u{200d}💻", "❤\u{fe0f}"] {
            assert_eq!(shown_name(name), name);
        }
        // Names and titles in other scripts stay as they are.
        for text in ["Lisa vahemälu", "إضافة ذاكرة", "キャッシュ 🎉"] {
            assert_eq!(printable_line(text), text);
        }
    }
}
