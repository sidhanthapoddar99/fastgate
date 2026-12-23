//! Which names mark a value as a secret: one rule for environment variables, command-line flags,
//! labelled arguments and request headers, so a value hidden in one view is hidden in all of them.
//!
//! A view that replaces a secret wherever it appears in its output uses [`hides`]: each such view
//! hides the value of its own core names whatever it holds, and the value of any other secret name
//! only when it could be a secret, so `--private myrepo` or `SORT_KEY=1` does not blank every
//! `myrepo` or `1` in a log.

mod masker;
mod url;

pub use masker::{Fate, Masker};
pub use url::{url_password_spans, url_passwords, without_userinfo};

/// What a secret value is replaced with, wherever fastgate shows text that could hold one.
pub const MASK: &str = "[redacted]";

/// What a person reads before sharing a file fastgate scrubbed, such as an export, in every place
/// that hands one over: the command's text and JSON, the live view and the file itself.
pub const BEFORE_SHARING: &str = "Review this zip before you share it. It holds fastgate's \
     settings, records and run logs, with the secrets, paths and names fastgate knows taken out, \
     but test logs may still hold secrets or private information it could not recognize. Remove \
     anything you do not want to send.";

/// Words in a name that mark its value as a secret, after `-` reads as `_` and letters as capitals.
/// `PRIVATE` also covers `PRIVATE_KEY`.
const SECRET_WORDS: [&str; 10] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "PRIVATE",
    "API_KEY",
    "AUTHORIZATION",
    "DATABASE_URL",
    "DSN",
];

/// Whether a name marks its value as a secret: it holds one of the secret words, or ends in
/// `_KEY`. Case is ignored and `-` counts as `_`, so `--api-key`, `Api-Key` and `API_KEY` agree.
pub fn is_secret_name(name: impl AsRef<[u8]>) -> bool {
    let normalized = normalize(name.as_ref());
    holds_any(&normalized, &SECRET_WORDS) || normalized.ends_with(b"_KEY")
}

/// The names a view hides whatever their value holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Always {
    /// The environment of a run, in its logs and on the terminal: a name holding one of
    /// [`VARIABLE_WORDS`], case ignored, or ending in `_KEY`.
    Variables,
    /// A command's environment, flags, labels and headers as `queue exec` captures them: a name
    /// holding one of [`COMMAND_WORDS`], case ignored and `-` read as `_`.
    Commands,
}

const VARIABLE_WORDS: [&str; 9] = [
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

const COMMAND_WORDS: [&str; 9] = [
    "TOKEN",
    "PASSWORD",
    "PASSWD",
    "SECRET",
    "API_KEY",
    "PRIVATE_KEY",
    "CREDENTIAL",
    "AUTHORIZATION",
    "DATABASE_URL",
];

impl Always {
    fn covers(self, name: &[u8]) -> bool {
        let (normalized, words): (Vec<u8>, &[&str]) = match self {
            Self::Variables => (name.to_ascii_uppercase(), &VARIABLE_WORDS),
            Self::Commands => (normalize(name), &COMMAND_WORDS),
        };
        holds_any(&normalized, words) || (self == Self::Variables && normalized.ends_with(b"_KEY"))
    }
}

/// The secret values among variables: the value of each whose name marks a secret for a log, with
/// each of its lines, because logs are read a line at a time, and the password of any URL.
pub fn values<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<&'a str> {
    let mut found = Vec::new();
    for (name, value) in vars {
        // This switch is no secret, and hiding its `1` would hide every 1 in the output.
        if name != crate::env::PRIVATE_QUEUE_ENV && hides(name, value, Always::Variables) {
            found.push(value);
            found.extend(value.lines());
        }
        found.extend(url_passwords(value));
    }
    found.retain(|value| !value.trim().is_empty());
    found
}

/// Whether a view that hides its `always` names hides this value of `name`: always for those
/// names, and for any other name [`is_secret_name`] marks only when the value could be a secret.
pub fn hides(name: impl AsRef<[u8]>, value: impl AsRef<[u8]>, always: Always) -> bool {
    let name = name.as_ref();
    always.covers(name) || (is_secret_name(name) && could_be_secret(value.as_ref()))
}

/// At least 8 bytes, and not a plain number or `true` or `false`.
fn could_be_secret(value: &[u8]) -> bool {
    let value = value.trim_ascii();
    let number = value.iter().any(u8::is_ascii_digit)
        && value
            .iter()
            .all(|b| b.is_ascii_digit() || b"+-.".contains(b));
    value.len() >= 8
        && !number
        && !value.eq_ignore_ascii_case(b"true")
        && !value.eq_ignore_ascii_case(b"false")
}

fn normalize(name: &[u8]) -> Vec<u8> {
    name.iter()
        .map(|b| match b {
            b'-' => b'_',
            other => other.to_ascii_uppercase(),
        })
        .collect()
}

fn holds_any(normalized: &[u8], words: &[&str]) -> bool {
    words.iter().any(|word| {
        normalized
            .windows(word.len())
            .any(|part| part == word.as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::{Always, hides, is_secret_name};

    #[test]
    fn every_word_either_list_had_still_marks_a_secret() {
        for name in [
            "GITHUB_TOKEN",
            "client_secret",
            "DB_PASSWORD",
            "MYSQL_PASSWD",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "PRIVATE_KEY",
            "SSH_PRIVATE",
            "--api-key",
            "Authorization",
            "Proxy-Authorization",
            "database_url",
            "SENTRY_DSN",
            "AWS_ACCESS_KEY",
        ] {
            assert!(is_secret_name(name), "{name}");
            assert!(is_secret_name(name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn a_dash_counts_as_an_underscore_and_case_is_ignored() {
        assert!(is_secret_name("signing-key"));
        assert!(is_secret_name("--database-url"));
        assert!(is_secret_name("x-auth-token"));
    }

    #[test]
    fn ordinary_names_stay_visible() {
        for name in [
            "HOME",
            "PATH",
            "--jobs",
            "Content-Type",
            "KEYRING_BACKEND",
            "MONKEY",
        ] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn a_core_name_hides_even_a_one_byte_value() {
        assert!(hides("GITHUB_TOKEN", "x", Always::Commands));
        assert!(hides("--password", "x", Always::Commands));
        assert!(hides("GITHUB_TOKEN", "x", Always::Variables));
        assert!(hides("MY_SSH_KEY", "1", Always::Variables));
        assert!(hides("SSH_PRIVATE", "1", Always::Variables));
        assert!(hides("SENTRY_DSN", "1", Always::Variables));
    }

    #[test]
    fn an_ordinary_value_of_a_wider_name_stays_visible() {
        assert!(!hides("--private", "myrepo", Always::Commands));
        assert!(!hides("--sort-key", "name", Always::Commands));
        assert!(!hides("--primary-key", "id", Always::Commands));
        assert!(!hides("MY_SSH_KEY", "1", Always::Commands));
        assert!(!hides("MY_SSH_KEY", "true", Always::Commands));
        assert!(!hides("SENTRY_DSN", "12345678.5", Always::Commands));
        assert!(!hides("AUTHORIZATION", "short", Always::Variables));
    }

    #[test]
    fn a_wider_name_hides_a_value_that_could_be_a_secret() {
        assert!(hides("GH_PRIVATE_TOKEN", "abcdefgh123", Always::Commands));
        assert!(hides("MY_SSH_KEY", "a".repeat(40), Always::Commands));
        assert!(hides("--private", "private-value-3", Always::Commands));
        assert!(hides("AUTHORIZATION", "Bearer hdr-0042", Always::Variables));
        assert!(hides("signing-key", "sig-0043", Always::Variables));
    }

    #[test]
    fn a_name_no_rule_marks_never_hides() {
        assert!(!hides("EDITOR", "a".repeat(40), Always::Variables));
        assert!(!hides("--jobs", "a".repeat(40), Always::Commands));
    }
}
