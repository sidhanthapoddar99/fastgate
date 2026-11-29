//! Keeping secrets out of logs and the terminal: the value of every variable whose name marks it
//! as a secret is replaced wherever it appears, because people without that access read logs.

use fast_gate_config::secret::url_password;
pub use fast_gate_config::secret::{MASK, is_secret_name};

/// Values shorter than this are not replaced, because a short value such as `1` would blank out
/// ordinary text everywhere.
const SHORTEST: usize = 6;

/// The secret values to hide.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Vec<String>,
    short: Vec<String>,
}

impl Redactor {
    /// The secrets among these variables: the value of each whose name marks a secret, and the
    /// password of any URL. A value of several lines is hidden line by line too, because logs and
    /// output are read a line at a time.
    pub fn from_vars<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut values: Vec<String> = Vec::new();
        for (k, v) in vars {
            if is_secret_name(k) {
                values.push(v.to_owned());
                values.extend(v.lines().map(str::to_owned));
            }
            values.extend(url_password(v).map(str::to_owned));
        }
        let (mut values, short): (Vec<_>, Vec<_>) = values
            .into_iter()
            .filter(|v| !v.trim().is_empty())
            .partition(|v| v.trim().len() >= SHORTEST);
        let escaped: Vec<String> = values
            .iter()
            .flat_map(|v| {
                let json = serde_json::to_string(v).expect("a string always serializes");
                let json = json[1..json.len() - 1].to_owned();
                let shell = v.replace('\'', "'\\''");
                let xml = v
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;")
                    .replace('\'', "&apos;");
                [json, shell, xml, crate::nextest::args::regex_escape(v)]
            })
            .collect();
        values.extend(escaped);
        values.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        values.dedup();
        Self { values, short }
    }

    /// The secrets in this process's environment and in `extra`. The environment is read as OS
    /// strings, because a variable that is not UTF-8 is legal; such a value is matched in its lossy
    /// form, which is how it would show in text.
    pub fn from_process(extra: &std::collections::BTreeMap<String, String>) -> Self {
        Self::from_process_and(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    }

    /// The secrets in this process's environment and in `extra`, which may name one variable
    /// more than once, as the targets and steps of one run can.
    pub fn from_process_and<'a>(extra: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let env: Vec<(String, String)> = std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let extra: Vec<(String, String)> = extra
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self::from_vars(
            env.iter()
                .chain(&extra)
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
    }

    pub fn sensitive(&self, text: &str) -> String {
        self.short
            .iter()
            .fold(self.apply(text), |out, value| out.replace(value, MASK))
    }

    pub fn with_filter(mut self, filter: &crate::contract::Filter) -> Self {
        if self.sensitive(filter.text()) != filter.text() {
            let private_name = match filter {
                crate::contract::Filter::Case(id) => id.name(),
                crate::contract::Filter::Holds(text) => text,
            };
            for part in [filter.text(), private_name] {
                self.values.push(part.to_owned());
                self.values.push(crate::nextest::args::regex_escape(part));
            }
            self.values.retain(|part| !part.is_empty());
            self.values
                .sort_by_key(|part| std::cmp::Reverse(part.len()));
        }
        self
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

    #[test]
    fn a_url_password_a_multiline_secret_and_an_escaped_one_are_hidden() {
        let r = Redactor::from_vars([
            ("DATABASE_URL", "postgres://app:pw-123456@db/x"),
            ("OTHER", "https://bot:zz9-plural@host"),
            (
                "SSH_PRIVATE",
                "-----BEGIN-----\nline-one-secret\n-----END-----",
            ),
            ("A_TOKEN", "tok<&>en99"),
        ]);
        assert_eq!(
            r.apply("conn pw-123456 and zz9-plural"),
            "conn [redacted] and [redacted]"
        );
        assert_eq!(r.apply("line-one-secret"), "[redacted]");
        assert_eq!(r.apply("<f>tok&lt;&amp;&gt;en99</f>"), "<f>[redacted]</f>");
    }
}
