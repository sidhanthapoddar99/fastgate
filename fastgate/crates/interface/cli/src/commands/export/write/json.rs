//! JSON scrubbed value by value, so the zip's JSON stays JSON and a value is scrubbed as it reads,
//! not as it is escaped. A document's strings go through the scrubber in one pass, joined by a
//! separator no rule touches, because a pass per string costs more than the scrubbing itself.

use super::{Out, argument_secrets};
use fastgate_analytics::commands::{SHORT_ID_LEN, is_short_id};
use fastgate_analytics::insights::track;
use fastgate_base::secret::{Always, MASK, hides};
use serde_json::{Map, Value};

/// What joins a document's strings for one pass: line breaks around a control character, where
/// every rule ends a match.
const JOIN: &str = "\n\u{1e}\n";

/// How one string of a document is scrubbed.
enum Piece {
    /// Through the scrubber.
    Text(String),
    /// A project's ID or name, as the project's plain name.
    Project(String),
    /// JSON held in a string, as the store keeps a command's words: scrubbed inside.
    Nested(Value),
    /// A value under a name that marks a secret, such as `password`: masked whole.
    Secret,
    /// As it stands: a column's name, which is fastgate's own, or a run's short ID, a hash. A reader
    /// of the export finds the values and the runs by them.
    Kept(String),
    /// The key that ties a failure to its cause, as a number. The key is a hash of the cause's whole
    /// text, by which a secret in it could be guessed, and masked it would tie nothing.
    Cause(String),
}

impl Out<'_> {
    /// JSON text scrubbed value by value, or as text when it is not JSON.
    pub(super) fn json_text(&mut self, text: &str) -> String {
        match serde_json::from_str::<Value>(text) {
            Ok(value) => self.json(value).to_string(),
            Err(_) => self.scrubbed(text),
        }
    }

    /// `value` with each key and string scrubbed. A field that names a project holds its plain
    /// name; a list of words is read as a command's, so a flag's secret goes as live output hides
    /// it.
    pub(super) fn json(&mut self, value: Value) -> Value {
        let mut pieces = Vec::new();
        self.collect(None, &value, false, &mut pieces);
        let mut done = self.pieces(pieces).into_iter();
        rebuild(value, &mut done)
    }

    /// The same for a table's row, whose own keys are the names of its columns.
    pub(super) fn row(&mut self, row: Value) -> Value {
        let Value::Object(columns) = &row else {
            return self.json(row);
        };
        let mut pieces = Vec::new();
        self.fields(columns, Piece::Kept, false, &mut pieces);
        let mut done = self.pieces(pieces).into_iter();
        rebuild(row, &mut done)
    }

    /// Each key and string of `value`, in the order [`rebuild`] puts them back. `under` says an
    /// enclosing key marks a secret, as `credentials` does in `{"credentials":{"value":"…"}}`, so
    /// every string inside it is one.
    fn collect(&mut self, key: Option<&str>, value: &Value, under: bool, pieces: &mut Vec<Piece>) {
        match value {
            Value::String(text) if under && !text.is_empty() => pieces.push(Piece::Secret),
            Value::String(text) => pieces.push(piece(key, text.clone())),
            Value::Array(items) => {
                // Under a secret key every item is masked whole, so no word rule may take over.
                let secrets = (!under).then(|| argument_secrets(items)).flatten();
                for item in items {
                    match (item, &secrets) {
                        (Value::String(word), Some(secrets)) => {
                            let word = self.masked(word, secrets);
                            pieces.push(piece(key, word));
                        }
                        _ => self.collect(key, item, under, pieces),
                    }
                }
            }
            Value::Object(fields) => self.fields(fields, Piece::Text, under, pieces),
            _ => {}
        }
    }

    /// The same for each field of an object, whose keys go as `named` says.
    fn fields(
        &mut self,
        fields: &Map<String, Value>,
        named: fn(String) -> Piece,
        under: bool,
        pieces: &mut Vec<Piece>,
    ) {
        for (name, inner) in fields {
            pieces.push(named(name.clone()));
            let under = under || (!inner.is_string() && marks(name));
            self.collect(Some(name), inner, under, pieces);
        }
    }

    /// Every piece scrubbed, the texts in one pass; one by one when a text holds the separator.
    fn pieces(&mut self, pieces: Vec<Piece>) -> Vec<String> {
        let texts: Vec<&str> = pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let joined = self.scrubbed(&texts.join(JOIN));
        let mut scrubbed: Vec<String> = joined.split(JOIN).map(str::to_owned).collect();
        if scrubbed.len() != texts.len() {
            scrubbed = texts.iter().map(|text| self.scrubbed(text)).collect();
        }
        let mut scrubbed = scrubbed.into_iter();
        pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(_) => scrubbed.next().unwrap_or_default(),
                Piece::Project(name) => {
                    *self.redactions.entry("project").or_default() += 1;
                    self.projects.plain(&name)
                }
                Piece::Nested(inner) => self.json(inner).to_string(),
                Piece::Kept(text) => text,
                Piece::Cause(key) => {
                    let next = self.causes.len() + 1;
                    format!("cause-{}", self.causes.entry(key).or_insert(next))
                }
                Piece::Secret => {
                    *self.redactions.entry("credential").or_default() += 1;
                    MASK.into()
                }
            })
            .collect()
    }
}

/// How `text` under `key` is scrubbed. The key is the value's label, so a value goes as the text
/// rule takes out `password=...`: by the names live output hides a command's words by.
fn piece(key: Option<&str>, text: String) -> Piece {
    if key == Some("short_id") && text.len() == SHORT_ID_LEN && is_short_id(&text) {
        return Piece::Kept(text);
    }
    if key == Some("cause_key") {
        return Piece::Cause(text);
    }
    // It names a detector, a target and a test, not a secret, and says what was found.
    if key == Some("key") && track::made(&text) {
        return Piece::Text(text);
    }
    if key.is_some_and(|k| hides(k, &text, Always::Commands)) && text != MASK {
        return Piece::Secret;
    }
    if key.is_some_and(|k| k.to_ascii_lowercase().contains("project")) && !text.is_empty() {
        return Piece::Project(text);
    }
    // Why an entry is ignored says something to whoever reads the export, and who did it does not.
    if key == Some("ignored")
        && let Ok(Value::Object(mut ignored)) = serde_json::from_str(&text)
    {
        ignored.remove("by");
        return Piece::Nested(Value::Object(ignored));
    }
    // JUnit keeps a test's output as printed, so JSON in it can start after a line break.
    if text.trim_start().starts_with(['[', '{'])
        && let Ok(inner) = serde_json::from_str::<Value>(&text)
    {
        return Piece::Nested(inner);
    }
    Piece::Text(text)
}

/// Whether `name` marks what it holds as a secret whatever that is, as live output hides a
/// command's `--token` or `password=` whatever follows. A plain number under it stays, because
/// only strings are scrubbed.
fn marks(name: &str) -> bool {
    hides(name, "", Always::Commands)
}

/// `value` with each key and string replaced, in [`Out::collect`]'s order, by the next of `done`.
fn rebuild(value: Value, done: &mut impl Iterator<Item = String>) -> Value {
    match value {
        Value::String(_) => Value::String(done.next().unwrap_or_default()),
        Value::Array(items) => Value::Array(items.into_iter().map(|i| rebuild(i, done)).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(_, inner)| {
                    let name = done.next().unwrap_or_default();
                    (name, rebuild(inner, done))
                })
                .collect(),
        ),
        other => other,
    }
}
