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

/// The password in a URL's user part, as in `postgres://user:password@host/db`, whatever the
/// variable's name, because a URL with a password is a credential.
pub fn url_password(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (user, _) = authority.rsplit_once('@')?;
    let (_, password) = user.split_once(':')?;
    (!password.is_empty()).then_some(password)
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
