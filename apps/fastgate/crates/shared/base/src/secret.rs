//! Which names mark a value as a secret: one rule for environment variables, command-line flags,
//! labelled arguments and request headers, so a value hidden in one view is hidden in all of them.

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
    let normalized: Vec<u8> = name
        .as_ref()
        .iter()
        .map(|b| match b {
            b'-' => b'_',
            other => other.to_ascii_uppercase(),
        })
        .collect();
    SECRET_WORDS.iter().any(|word| {
        normalized
            .windows(word.len())
            .any(|part| part == word.as_bytes())
    }) || normalized.ends_with(b"_KEY")
}

#[cfg(test)]
mod tests {
    use super::is_secret_name;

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
}
