//! Keeping secrets out of logs and the terminal: the value of every variable whose name marks it
//! as a secret is replaced wherever it appears, because people without that access read logs.

use fast_gate_config::secret::url_password;
pub use fast_gate_config::secret::{MASK, is_secret_name};

/// The secret values and literal encodings to hide, longest first.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Vec<String>,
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
        Self::default().with_values(values)
    }

    fn with_values(mut self, values: impl IntoIterator<Item = String>) -> Self {
        for value in values {
            if value.trim().is_empty() {
                continue;
            }
            let json = serde_json::to_string(&value).expect("a string always serializes");
            self.values.extend([
                json[1..json.len() - 1].to_owned(),
                value.replace('\'', "'\\''"),
                value
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;")
                    .replace('\'', "&apos;"),
                crate::nextest::args::regex_escape(&value),
                value,
            ]);
        }
        self.values
            .sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        self.values.dedup();
        self
    }

    /// Command arguments can carry a URL credential even when no environment variable has it.
    pub fn with_arguments<'a>(self, args: impl IntoIterator<Item = &'a String>) -> Self {
        self.with_values(
            args.into_iter()
                .filter_map(|arg| url_password(arg))
                .map(str::to_owned),
        )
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

    pub fn with_filter(self, filter: &crate::contract::Filter) -> Self {
        if self.apply(filter.text()) == filter.text() {
            return self;
        }
        let private_name = match filter {
            crate::contract::Filter::Case(id) => id.name(),
            crate::contract::Filter::Holds(text) => text,
        };
        self.with_values([filter.text().to_owned(), private_name.to_owned()])
    }

    /// Masks the original text once. In particular a short secret inside the mask word must
    /// not change markers already present or inserted for another secret.
    pub fn apply(&self, mut text: &str) -> String {
        if self.values.is_empty() {
            return text.to_owned();
        }
        let mut out = String::with_capacity(text.len());
        while let Some((at, len)) = self.next_match(text) {
            out.push_str(&text[..at]);
            out.push_str(MASK);
            text = &text[at + len..];
        }
        out.push_str(text);
        out
    }

    fn next_match(&self, text: &str) -> Option<(usize, usize)> {
        text.char_indices().find_map(|(at, _)| {
            let tail = &text[at..];
            self.values
                .iter()
                .find(|value| tail.starts_with(value.as_str()))
                .map(|value| value.len())
                .filter(|len| *len > MASK.len() || !tail.starts_with(MASK))
                .or_else(|| tail.starts_with(MASK).then_some(MASK.len()))
                .map(|len| (at, len))
        })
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
            "token [redacted] pass [redacted] key [redacted] home /home/someone [redacted]"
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
    #[test]
    fn short_secrets_in_the_mask_word_do_not_change_it() {
        let r = Redactor::from_vars([("A_TOKEN", "e"), ("B_TOKEN", "hello")]);
        let text = "[redacted] 123 e hello";
        assert_eq!(r.apply(text), "[redacted] 123 [redacted] [redacted]");
    }
}
