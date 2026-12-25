//! [`DeError`]: one fault in one value, with its place, its key and the diagnostic it becomes.

use crate::config::load::migrate::canonical_key;
use crate::config::tree::join_key;
use crate::config::tree::source::Source;
use fastgate_diag::{Diagnostic, codes};
use serde::de::{self, Unexpected};
use std::fmt;

/// What went wrong with one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    UnknownKey { allowed: Vec<String> },
    WrongType,
    MissingKey,
    BadValue,
    Other,
}

/// One error, located at the value that caused it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeError {
    pub kind: Kind,
    pub message: String,
    pub source: Option<Source>,
    pub key: String,
    /// For a missing key, the field name; the key is the table's until the error is located.
    missing: Option<String>,
}

impl DeError {
    pub(super) fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
            key: String::new(),
            missing: None,
        }
    }

    /// Fills in the place, unless an inner value already did.
    pub(super) fn locate(mut self, source: &Source, key: &str) -> Self {
        if self.source.is_none() {
            self.source = Some(source.clone());
            self.key = match self.missing.take() {
                Some(field) => join_key(key, &field),
                None => key.to_owned(),
            };
        }
        self
    }

    /// The diagnostic for this error.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let code = match self.kind {
            Kind::UnknownKey { .. } => &codes::config::UNKNOWN_KEY,
            Kind::WrongType => &codes::config::WRONG_TYPE,
            Kind::MissingKey => &codes::config::MISSING_KEY,
            Kind::BadValue | Kind::Other => &codes::config::BAD_VALUE,
        };
        let subject = if self.key.is_empty() {
            "the file".to_owned()
        } else {
            format!("`{}`", self.key)
        };
        let cause = match &self.kind {
            Kind::UnknownKey { .. } => format!("unknown key {subject}"),
            Kind::MissingKey => format!("{subject} is required"),
            _ => format!("{subject}: {}", self.message),
        };
        let source = self.source.clone().unwrap_or_default();
        let mut diag = source.place(Diagnostic::error(code, cause), &self.key);
        // An unknown key is explained by its table, which lists the keys it takes.
        let explained = match &self.kind {
            Kind::UnknownKey { .. } => parent_key(&self.key),
            _ => &self.key,
        };
        if let Some(next) = explain_hint(explained) {
            diag = diag.next(next);
        }
        if let Kind::UnknownKey { allowed } = &self.kind {
            if let Some(new) = canonical_key(&self.key) {
                diag = diag.note(format!("`{}` is now `{new}`", self.key));
            }
            let field = self.key.rsplit('.').next().unwrap_or(&self.key);
            if let Some(near) = closest(field, allowed.iter().map(String::as_str)) {
                diag = diag.note(format!("did you mean `{near}`?"));
            }
            diag = diag.note(format!("allowed here: {}", allowed.join(", ")));
        }
        diag
    }
}

impl fmt::Display for DeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DeError {}

/// The key a dotted key sits in: `target.t.ownz` is in `target.t`; a top-level key in none.
fn parent_key(key: &str) -> &str {
    key.rfind('.').map_or("", |i| &key[..i])
}

/// The command that explains a key, when there is a key to explain.
pub(in crate::config) fn explain_hint(key: &str) -> Option<String> {
    (!key.is_empty()).then(|| format!("fastgate config explain {key}"))
}

/// What was found, in TOML's words. The user's own value is quoted as written, never passed
/// through [`toml_words`], so a value such as `"a map"` is not rewritten.
fn found(unexp: Unexpected<'_>) -> String {
    match unexp {
        Unexpected::Seq => "an array".into(),
        Unexpected::Map => "a table".into(),
        Unexpected::Str(s) => format!("the string `{s}`"),
        other => other.to_string(),
    }
}

/// serde's words for TOML's: a sequence is an array, a map or a struct is a table.
fn toml_words(text: String) -> String {
    let mut text = text
        .replace("a sequence", "an array")
        .replace("sequence", "an array")
        .replace("a map", "a table")
        .replace("map", "a table");
    while let Some(i) = text.find("struct ") {
        let rest = &text[i + "struct ".len()..];
        let name_len = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        text = format!("{}a table{}", &text[..i], &rest[name_len..]);
    }
    text
}

impl de::Error for DeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::new(Kind::Other, msg.to_string())
    }

    fn invalid_type(unexp: Unexpected<'_>, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::WrongType,
            format!(
                "expected {}, found {}",
                toml_words(exp.to_string()),
                found(unexp)
            ),
        )
    }

    fn invalid_value(unexp: Unexpected<'_>, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::BadValue,
            format!(
                "expected {}, found {}",
                toml_words(exp.to_string()),
                found(unexp)
            ),
        )
    }

    fn invalid_length(len: usize, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::BadValue,
            format!(
                "expected {}, found {len} entries",
                toml_words(exp.to_string())
            ),
        )
    }

    fn unknown_variant(variant: &str, expected: &'static [&'static str]) -> Self {
        Self::new(
            Kind::BadValue,
            format!(
                "`{variant}` is not allowed; use one of {}",
                quoted(expected)
            ),
        )
    }

    fn unknown_field(field: &str, expected: &'static [&'static str]) -> Self {
        Self::new(
            Kind::UnknownKey {
                allowed: expected.iter().map(|s| (*s).to_owned()).collect(),
            },
            format!("unknown key `{field}`"),
        )
    }

    fn missing_field(field: &'static str) -> Self {
        let mut e = Self::new(Kind::MissingKey, format!("`{field}` is required"));
        e.missing = Some(field.to_owned());
        e
    }
}

fn quoted(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The allowed name closest to a misspelt one, when it is close enough to be a typo.
pub(in crate::config) fn closest<'a>(
    name: &str,
    allowed: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    allowed
        .into_iter()
        .map(|a| (edit_distance(name, a), a))
        .filter(|(d, a)| *d <= (a.len() / 3).max(1))
        .min_by_key(|(d, _)| *d)
        .map(|(_, a)| a)
}

/// Edit distance where swapping two neighbouring letters counts as one edit, as in `lits` for `list`.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_words_become_toml_words() {
        assert_eq!(
            toml_words("expected struct RuleDef, found a sequence".into()),
            "expected a table, found an array"
        );
        let e = <DeError as de::Error>::invalid_type(
            Unexpected::Str("a map of a sequence"),
            &"a sequence",
        );
        assert_eq!(
            e.message,
            "expected an array, found the string `a map of a sequence`"
        );
        assert_eq!(edit_distance("pathz", "paths"), 1);
        assert_eq!(edit_distance("lits", "list"), 1);
    }
}
