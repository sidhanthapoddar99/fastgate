//! Keeping secrets out of logs and the terminal: the value of every variable whose name marks it
//! as a secret is replaced wherever it appears, because people without that access read logs.

/// Words in a variable's name that mark its value as a secret.
const SECRET_WORDS: [&str; 7] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "PRIVATE",
    "API_KEY",
];

/// Values shorter than this are not replaced, because a short value such as `1` would blank out
/// ordinary text everywhere.
const SHORTEST: usize = 6;

/// What a secret value is replaced with.
pub const MASK: &str = "[redacted]";

/// The secret values to hide.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Vec<String>,
}

impl Redactor {
    /// The secrets among these variables.
    pub fn from_vars<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut values: Vec<String> = vars
            .into_iter()
            .filter(|(k, v)| is_secret_name(k) && v.len() >= SHORTEST)
            .map(|(_, v)| v.to_owned())
            .collect();
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values.dedup();
        Self { values }
    }

    /// The secrets in this process's environment and in `extra`.
    pub fn from_process(extra: &std::collections::BTreeMap<String, String>) -> Self {
        let env: Vec<(String, String)> = std::env::vars().collect();
        Self::from_vars(
            env.iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .chain(extra.iter().map(|(k, v)| (k.as_str(), v.as_str()))),
        )
    }

    /// `text` with every secret value replaced.
    pub fn apply(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for v in &self.values {
            if out.contains(v.as_str()) {
                out = out.replace(v.as_str(), MASK);
            }
        }
        out
    }
}

/// Whether a variable's name marks its value as a secret.
pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_WORDS.iter().any(|w| upper.contains(w)) || upper.ends_with("_KEY")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_values_are_hidden_and_others_kept() {
        let r = Redactor::from_vars([
            ("GITHUB_TOKEN", "ghp_abcdef123"),
            ("DB_PASSWORD", "hunter22"),
            ("AWS_ACCESS_KEY", "AKIA12345"),
            ("HOME", "/home/someone"),
            ("SHORT_SECRET", "x1"),
        ]);
        let text = "token ghp_abcdef123 pass hunter22 key AKIA12345 home /home/someone x1";
        assert_eq!(
            r.apply(text),
            "token [redacted] pass [redacted] key [redacted] home /home/someone x1"
        );
    }
}
