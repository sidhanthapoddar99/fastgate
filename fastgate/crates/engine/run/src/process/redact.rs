//! Keeping secrets out of logs and the terminal: the value of every variable whose name marks it
//! as a secret is replaced wherever it appears, because people without that access read logs.

use fastgate_base::secret::url_passwords;
use fastgate_workspace::config::secret::Secrets;
use std::{collections::BTreeSet, sync::Arc};

fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let meta = "\\.+*?()|[]{}^$/".contains(c);
            meta.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

/// The secret values and literal encodings to hide.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    secrets: Secrets,
    /// Values that are hidden only in a URL, though a name or a URL marks them as a secret.
    open: Arc<BTreeSet<String>>,
}

impl Redactor {
    /// Hides none of `values` from now on, but each password in a URL. They stand in the project's
    /// own files, and often are ordinary words, such as `test`.
    pub(crate) fn open_to(values: &BTreeSet<String>) -> Self {
        Self {
            open: Arc::new(values.clone()),
            ..Self::default()
        }
    }

    /// The secrets among these variables, as [`Redactor::with_vars`] finds them.
    pub fn from_vars<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self::default().with_vars(vars)
    }

    /// These secrets and those among `vars`: the value of each whose name marks a secret, and the
    /// password of any URL. A value of several lines is hidden line by line too, because logs and
    /// output are read a line at a time.
    pub fn with_vars<'a>(self, vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let values = fastgate_base::secret::values(vars);
        self.with_values(values.into_iter().map(str::to_owned))
    }

    pub(crate) fn with_values(self, values: impl IntoIterator<Item = String>) -> Self {
        let open = |v: &String| v.trim().is_empty() || self.open.contains(v);
        let shown = values.into_iter().filter(|v| !open(v));
        let encoded = shown.flat_map(|value| {
            let json = serde_json::to_string(&value).expect("a string always serializes");
            [
                json[1..json.len() - 1].to_owned(),
                value.replace('\'', "'\\''"),
                value
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;")
                    .replace('\'', "&apos;"),
                regex_escape(&value),
                value,
            ]
        });
        let secrets = self.secrets.with(encoded);
        Self {
            secrets,
            open: self.open,
        }
    }

    /// Command arguments can carry a URL credential even when no environment variable has it.
    pub fn with_arguments<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        let found: Vec<String> = args
            .into_iter()
            .flat_map(|arg| {
                url_passwords(arg.as_ref())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        self.with_values(found)
    }

    /// The secrets in this process's environment and in `extra`, which may name one variable
    /// more than once, as the targets and steps of one run can. The environment is read as OS
    /// strings, because a variable that is not UTF-8 is legal; such a value is matched in its lossy
    /// form, which is how it would show in text.
    pub fn from_process_and<'a>(extra: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self::default().with_process_and(extra)
    }

    /// `self` that also hides what [`Self::from_process_and`] finds.
    pub(crate) fn with_process_and<'a>(
        self,
        extra: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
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
        self.with_vars(
            env.iter()
                .chain(&extra)
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
    }

    pub fn with_filter(self, filter: &crate::contract::Filter) -> Self {
        filter
            .texts()
            .iter()
            .fold(self, |r, text| r.with_filter_text(filter, text))
    }

    /// `self` that also hides `text` of `filter` when a password is in it, with the case name of
    /// an exact case.
    fn with_filter_text(self, filter: &crate::contract::Filter, text: &str) -> Self {
        let masked = self.with_values(url_passwords(text).map(str::to_owned));
        if masked.apply(text) == text {
            return masked;
        }
        let private_name = match filter {
            crate::contract::Filter::Case(id) => id.name(),
            crate::contract::Filter::Holds(_) => text,
        };
        masked.with_values([text.to_owned(), private_name.to_owned()])
    }

    /// Use the same check before displaying a path or deriving any hint from it.
    pub fn visible_ignored(&self, path: &std::path::Path) -> Option<String> {
        fastgate_cache::files::ignored::visible_path(path, |name| self.protects(name))
    }

    pub(crate) fn ignored_description(&self, path: &std::path::Path) -> String {
        self.visible_ignored(path).map_or_else(
            || "1 protected ignored file".into(),
            |path| format!("the ignored `{path}`"),
        )
    }

    /// Whether masking could cover any part of this name, without allocating
    /// the masked text for each candidate in a file inventory.
    pub(crate) fn protects(&self, text: &str) -> bool {
        self.secrets.found_in(text) || url_passwords(text).next().is_some()
    }

    /// Masks the original text once, including overlapping values.
    pub fn apply(&self, text: &str) -> String {
        self.secrets.mask(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::secret::MASK;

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
    fn every_name_the_shared_secret_rule_marks_is_hidden() {
        let r = Redactor::from_vars([
            ("AUTHORIZATION", "Bearer hdr-0042"),
            ("signing-key", "sig-0043"),
            ("SENTRY_DSN", "https://dsn-0044.invalid"),
            ("EDITOR", "vim"),
        ]);
        assert_eq!(
            r.apply("a Bearer hdr-0042 b sig-0043 c https://dsn-0044.invalid d vim"),
            "a [redacted] b [redacted] c [redacted] d vim"
        );
    }

    #[test]
    fn a_core_name_hides_a_short_value_and_a_wider_name_only_a_long_one() {
        let r = Redactor::from_vars([("MY_SSH_KEY", "7"), ("AUTHORIZATION", "short")]);
        assert_eq!(r.apply("key 7 auth short"), "key [redacted] auth short");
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
    #[test]
    fn overlapping_secrets_and_existing_masks_are_covered_in_full() {
        let redactor = Redactor::from_vars([
            ("A_TOKEN", "abc123"),
            ("B_TOKEN", "123xyz"),
            ("C_TOKEN", "redacted]suffix123"),
        ]);
        assert_eq!(
            redactor.apply("abc123xyz [redacted]suffix123"),
            "[redacted] [redacted]"
        );
    }

    #[test]
    fn a_password_in_an_argument_is_hidden_bare_and_one_seen_only_in_the_output_in_its_url() {
        let arguments = ["echo https://user:configuredPass71@configured.invalid;EMAIL=a@b.invalid"]
            .map(str::to_owned);
        let found = "from the tool: https://user:produced;raw'Pass@produced.invalid";
        let masked = "from the tool: https://user:[redacted]@produced.invalid";
        let r = Redactor::default().with_arguments(&arguments);
        assert_eq!(
            r.apply(&format!("configuredPass71\n{found}")),
            format!("{MASK}\n{masked}")
        );
        assert_eq!(
            Redactor::default().apply(found),
            masked,
            "a run with no configured secret masks it too"
        );
    }

    #[test]
    fn a_password_only_in_the_filter_is_also_a_secret() {
        let url = "https://user:filterPassword@host/path";
        let r =
            Redactor::default().with_filter(&crate::contract::Filter::Holds(vec![url.to_owned()]));
        assert_eq!(r.apply(url), MASK);
        assert_eq!(r.apply("plain filterPassword"), format!("plain {MASK}"));
        let other = "https://user:secondPassword@host/path";
        let both = crate::contract::Filter::Holds(vec!["plain".into(), other.into()]);
        let r = Redactor::default().with_filter(&both);
        assert_eq!(r.apply(other), MASK);
        assert_eq!(r.apply("plain"), "plain");
    }
}
