//! What a key's schema lets it hold: the kind that a person edits, and the value that is written
//! for what the person typed.

use super::{Kind, Value};
use crate::config::view::files::comment::unwrap;
use crate::config::view::files::shape::{Defs, forms, forms_at};
use crate::config::view::key_path::Step;
use crate::config::view::schema::{self, File};
use serde_json::Value as Json;

/// Everything that a key takes, from every form in which its value may be written.
#[derive(Debug, Default)]
pub(super) struct Takes {
    /// Each fixed value with what it means.
    words: Vec<(Json, String)>,
    /// The types of one value, such as `string`.
    types: Vec<String>,
    /// A list of values that are no lists or tables themselves.
    list: bool,
    pattern: Option<String>,
    min: Option<i64>,
    max: Option<i64>,
}

impl Takes {
    /// What the key `inside` a file of this kind takes.
    pub(super) fn of(file: File, inside: &[Step]) -> Self {
        let (forms, defs) = forms_at(schema::of(file), inside);
        let mut takes = Self::default();
        for form in forms {
            takes.add(form, defs);
        }
        takes
    }

    fn add(&mut self, form: &Json, defs: Defs<'_>) {
        let each = |key: &str| form.get(key).and_then(Json::as_array).into_iter().flatten();
        let said = form.get("description").and_then(Json::as_str);
        if let Some(word) = form.get("const") {
            self.words
                .push((word.clone(), said.map(unwrap).unwrap_or_default()));
            return;
        }
        if form.get("enum").is_some() || form.get("oneOf").is_some() {
            self.words
                .extend(each("enum").map(|word| (word.clone(), String::new())));
            each("oneOf").for_each(|one| self.add(one, defs));
            return;
        }
        match form.get("type") {
            Some(Json::String(one)) => self.add_type(one, form, defs),
            Some(Json::Array(_)) => {
                let types = each("type").filter_map(Json::as_str);
                types.for_each(|one| self.add_type(one, form, defs));
            }
            _ => {}
        }
    }

    fn add_type(&mut self, word: &str, form: &Json, defs: Defs<'_>) {
        match word {
            // A person removes a key instead of writing nothing.
            "null" | "object" => {}
            "array" => {
                let items = form.get("items").into_iter();
                let mut items = items.flat_map(|items| forms(items, defs));
                self.list |= items.any(is_plain);
            }
            word => {
                self.types.push(word.to_owned());
                let bound = |key: &str| form.get(key).and_then(Json::as_i64);
                let pattern = form.get("pattern").and_then(Json::as_str);
                self.pattern = self.pattern.take().or(pattern.map(str::to_owned));
                (self.min, self.max) =
                    (self.min.or(bound("minimum")), self.max.or(bound("maximum")));
            }
        }
    }

    fn has(&self, word: &str) -> bool {
        self.types.iter().any(|one| one == word)
    }

    /// What a person edits the key as.
    pub(super) fn kind(&self) -> Kind {
        let text = |example| Kind::Text {
            pattern: self.pattern.clone(),
            example,
        };
        match (self.types.as_slice(), self.words.first()) {
            _ if self.list => Kind::List,
            ([], None) => Kind::Other,
            ([], Some(_)) => Kind::OneOf(self.choices()),
            ([one], None) if one == "boolean" => Kind::Flag,
            ([one], Some(_)) if one == "boolean" => Kind::OneOf(self.choices()),
            ([one], None) if one == "integer" => Kind::Number {
                min: self.min,
                max: self.max,
            },
            (_, None) => text(self.pattern.as_deref().and_then(example)),
            (_, Some((first, _))) => text(Some(word(first))),
        }
    }

    /// Every fixed value, with both words of a yes or no that the key takes too.
    fn choices(&self) -> Vec<(String, String)> {
        let words = self.words.iter();
        let mut choices: Vec<_> = words
            .map(|(value, says)| (word(value), says.clone()))
            .collect();
        for flag in ["true", "false"]
            .into_iter()
            .filter(|_| self.has("boolean"))
        {
            if !choices.iter().any(|(value, _)| value == flag) {
                choices.push((flag.to_owned(), String::new()));
            }
        }
        choices
    }

    /// Whether the kind can show and write back this value of a file.
    pub(super) fn holds(&self, value: &Json) -> bool {
        match value {
            Json::Object(_) => false,
            Json::Array(items) => {
                self.list && items.iter().all(|one| !one.is_array() && !one.is_object())
            }
            _ => true,
        }
    }

    /// What the file gets for `value`, or why the key does not take it. `was` is what stands there.
    pub(super) fn fit(&self, value: &Value, was: Option<&Json>) -> Result<Json, String> {
        let fitted = match value {
            Value::Flag(on) => {
                let on = Json::Bool(*on);
                let known = self.has("boolean") || self.words.iter().any(|(word, _)| *word == on);
                known.then_some(on)
            }
            Value::Number(number) => self.is_number().then(|| Json::from(*number)),
            Value::Text(text) => self.written_text(text),
            Value::List(items) => self.list.then(|| self.written_list(items, was)),
        };
        fitted.ok_or_else(|| self.refused(value))
    }

    fn is_number(&self) -> bool {
        self.has("integer") || self.has("number")
    }

    /// One text for one item, where the key takes that and no list stands there yet.
    fn written_list(&self, items: &[String], was: Option<&Json>) -> Json {
        match items {
            [one] if self.has("string") && !was.is_some_and(Json::is_array) => {
                Json::from(one.as_str())
            }
            items => Json::from(items.to_vec()),
        }
    }

    /// A word that names a fixed value is that value, whatever its type; else a whole number or a
    /// yes or no where the key takes one; else text where it takes text.
    fn written_text(&self, text: &str) -> Option<Json> {
        let mut named = self.words.iter().map(|(value, _)| value);
        let named = named.find(|value| word(value) == text).cloned();
        // `007` stays the text that it is.
        let number = text.parse::<i64>().ok();
        let number = number.filter(|number| self.is_number() && number.to_string() == text);
        let flag = text.parse::<bool>().ok().filter(|_| self.has("boolean"));
        named
            .or(number.map(Json::from))
            .or(flag.map(Json::Bool))
            .or_else(|| self.has("string").then(|| Json::from(text)))
    }

    fn refused(&self, value: &Value) -> String {
        let mut words: Vec<String> = Vec::new();
        words.extend(
            self.words
                .iter()
                .map(|(value, _)| format!("`{}`", word(value))),
        );
        let types = self.types.iter().map(|one| match one.as_str() {
            "string" => "a text",
            "boolean" => "`true` or `false`",
            _ => "a number",
        });
        for one in types.chain(self.list.then_some("a list")) {
            if !words.iter().any(|known| known == one) {
                words.push(one.to_owned());
            }
        }
        let given = match value {
            Value::Flag(_) => "a yes or no",
            Value::Number(_) => "a number",
            Value::Text(_) => "this text",
            Value::List(_) => "a list",
        };
        format!("it takes {}, not {given}", words.join(" or "))
    }
}

/// Whether a form is one value, and no list or table.
fn is_plain(form: &Json) -> bool {
    let nested = |one: &Json| matches!(one.as_str(), Some("array" | "object"));
    match form.get("type") {
        Some(Json::Array(types)) => !types.iter().any(nested),
        Some(one) => !nested(one),
        None => true,
    }
}

/// One value the shared patterns take, so the editor can show a person what to write.
fn example(pattern: &str) -> Option<String> {
    let known = [
        (fastgate_base::duration::PATTERN, "90s"),
        (fastgate_base::amount::THREADS_PATTERN, "75%"),
        (fastgate_base::amount::MEMORY_PATTERN, "8GiB"),
        (fastgate_base::version::VERSION_PATTERN, "0.9.0"),
    ];
    let found = known.iter().find(|(known, _)| *known == pattern);
    found.map(|(_, example)| (*example).to_owned())
}

/// A fixed value as a person writes it: a text bare, anything else as JSON writes it.
fn word(value: &Json) -> String {
    let text = value.as_str().map(str::to_owned);
    text.unwrap_or_else(|| value.to_string())
}
