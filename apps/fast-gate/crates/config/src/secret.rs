//! Which variables hold secrets, one rule for every place that shows a value: the logs and the
//! terminal of a run, and the config views. People without that access read all of them.

use std::ops::Range;

/// Words in a variable's name that mark its value as a secret.
const SECRET_WORDS: [&str; 9] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "PRIVATE",
    "API_KEY",
    "DATABASE_URL",
    "DSN",
];

/// What a secret value is replaced with.
pub const MASK: &str = "[redacted]";

/// Whether a variable's name marks its value as a secret.
pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_WORDS.iter().any(|w| upper.contains(w)) || upper.ends_with("_KEY")
}

/// The first URL password in text, for callers showing a single value.
pub fn url_password(value: &str) -> Option<&str> {
    url_passwords(value).next()
}

/// The userinfo password in every URL within an environment value, filter or argument.
pub fn url_passwords(value: &str) -> impl Iterator<Item = &str> {
    url_password_ranges(value).map(|span| &value[span])
}

fn url_password_ranges(text: &str) -> impl Iterator<Item = Range<usize>> {
    text.match_indices("://").filter_map(|(scheme_end, _)| {
        let before_scheme = text[..scheme_end]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let scheme = text[before_scheme.len()..scheme_end]
            .trim_start_matches(|c: char| !c.is_ascii_alphabetic());
        if scheme.is_empty() {
            return None;
        }
        // Shell expansions can put a modifier such as `:-` straight before the scheme.
        let before_scheme = &text[..scheme_end - scheme.len()];
        let start = scheme_end + 3;
        let authority = text[start..]
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '<' | '>' | '"' | '`' | '|')
            })
            .next()?;
        // A shell separator after the userinfo ends this URL before any adjacent assignment.
        // Inside userinfo, semicolons, ampersands and apostrophes can belong to the password.
        let (first_userinfo, host_and_tail) = authority.split_once('@')?;
        let quoted = before_scheme.ends_with(['\'', '"']);
        let host_end = host_and_tail.find(|c| {
            c == '='
                || (!quoted && matches!(c, ';' | '&' | '(' | ')'))
                || (before_scheme.ends_with('\'') && c == '\'')
        });
        let authority = host_end.map_or(authority, |end| {
            &authority[..first_userinfo.len() + 1 + end]
        });
        let (userinfo, _) = authority.rsplit_once('@')?;
        let (user, password) = userinfo.split_once(':')?;
        let password_start = start + user.len() + 1;
        (!password.is_empty()).then_some(password_start..password_start + password.len())
    })
}

/// Masks URL passwords and each occurrence of the nonempty values, ordered longest first.
/// Preserves existing markers and covers overlapping secrets in one pass.
pub fn mask_values(text: &str, values: &[impl AsRef<str>]) -> String {
    let mut passwords = url_password_ranges(text).peekable();
    if values.is_empty() && passwords.peek().is_none() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut span: Option<Range<usize>> = None;
    for (at, _) in text.char_indices() {
        let url_len = passwords
            .next_if(|password| password.start == at)
            .map_or(0, |password| password.len());
        let len = masked_len(&text[at..], values).max(url_len);
        if len == 0 {
            continue;
        }
        if let Some(active) = span.as_mut()
            && at < active.end
        {
            active.end = active.end.max(at + len);
            continue;
        }
        if let Some(covered) = span.replace(at..at + len) {
            out.push_str(&text[cursor..covered.start]);
            out.push_str(MASK);
            cursor = covered.end;
        }
    }
    if let Some(covered) = span {
        out.push_str(&text[cursor..covered.start]);
        out.push_str(MASK);
        cursor = covered.end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn masked_len(tail: &str, values: &[impl AsRef<str>]) -> usize {
    let secret = values
        .iter()
        .map(AsRef::as_ref)
        .find(|value| tail.starts_with(value))
        .map_or(0, str::len);
    let marker = if tail.starts_with(MASK) {
        MASK.len()
    } else {
        0
    };
    secret.max(marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_url_passwords_mark_secrets() {
        assert!(is_secret_name("GITHUB_TOKEN"));
        assert!(is_secret_name("database_url"));
        assert!(is_secret_name("AWS_ACCESS_KEY"));
        assert!(!is_secret_name("HOME"));
        assert_eq!(
            url_password("postgres://app:s3cret@db:5432/x"),
            Some("s3cret")
        );
        assert_eq!(url_password("https://example.com/a@b"), None);
        assert_eq!(url_password("https://user@example.com"), None);
    }
}
