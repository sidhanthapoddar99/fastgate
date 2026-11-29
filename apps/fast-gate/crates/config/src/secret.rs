//! Which variables hold secrets, one rule for every place that shows a value: the logs and the
//! terminal of a run, and the config views. People without that access read all of them.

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
    value.match_indices("://").filter_map(|(at, _)| {
        let before_scheme = value[..at]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let authority = value[at + 3..]
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '<' | '>' | '"' | '`')
            })
            .next()?;
        // An apostrophe inside userinfo is legal. Once the userinfo has ended,
        // the closing shell quote bounds the URL before any adjacent assignment.
        let authority = if before_scheme.ends_with('\'')
            && let Some((userinfo, host)) = authority.split_once('@')
            && let Some(end) = host.find('\'')
        {
            &authority[..userinfo.len() + 1 + end]
        } else {
            authority
        };
        authority_password(authority)
    })
}

fn authority_password(authority: &str) -> Option<&str> {
    let (user, _) = authority.rsplit_once('@')?;
    let (_, password) = user.split_once(':')?;
    (!password.is_empty()).then_some(password)
}

/// Masks every original occurrence of the nonempty values, ordered longest first.
/// Preserves existing markers and covers overlapping secrets in one pass.
pub fn mask_values(text: &str, values: &[impl AsRef<str>]) -> String {
    if values.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut span: Option<std::ops::Range<usize>> = None;
    for (at, _) in text.char_indices() {
        let len = masked_len(&text[at..], values);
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
