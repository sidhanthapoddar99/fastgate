//! Reads and sets single keys in the text of a settings file, keeping its comments, its order and
//! every other key. `fastgate setup` uses it on the global `fastgate.toml`. It checks only that the
//! text is TOML; the caller loads the result with the config reader before it trusts it.

use std::fmt;

/// A value that a settings file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Text(String),
    Flag(bool),
    Number(i64),
}

impl fmt::Display for Setting {
    /// As TOML writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "{}", toml_edit::Value::from(text.as_str())),
            Self::Flag(on) => write!(f, "{on}"),
            Self::Number(n) => write!(f, "{n}"),
        }
    }
}

/// One key of one table, such as `cpu` in `[reserve]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key<'a> {
    pub table: &'a str,
    pub name: &'a str,
}

impl fmt::Display for Key<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.table, self.name)
    }
}

/// Sets `key` to a value, or removes it with `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit<'a> {
    pub key: Key<'a>,
    pub to: Option<Setting>,
}

/// The value `text` gives `key`, or `None` when it sets none. A value of another kind, such as an
/// array, is an error, because no setting here takes one.
pub fn value(text: &str, key: Key<'_>) -> Result<Option<Setting>, String> {
    let doc = parse(text)?;
    let Some(item) = doc.get(key.table).and_then(|t| t.get(key.name)) else {
        return Ok(None);
    };
    let value = item.as_value();
    if let Some(text) = value.and_then(toml_edit::Value::as_str) {
        Ok(Some(Setting::Text(text.to_owned())))
    } else if let Some(on) = value.and_then(toml_edit::Value::as_bool) {
        Ok(Some(Setting::Flag(on)))
    } else if let Some(n) = value.and_then(toml_edit::Value::as_integer) {
        Ok(Some(Setting::Number(n)))
    } else {
        Err(format!(
            "`{key}` is not a string, a true or false, or a whole number"
        ))
    }
}

/// `text` with every edit made. A table that an edit needs is added at the end; a removal from a
/// table that is not there changes nothing.
pub fn edited(text: &str, edits: &[Edit<'_>]) -> Result<String, String> {
    let mut doc = parse(text)?;
    for edit in edits {
        let Key { table, name } = edit.key;
        match &edit.to {
            Some(to) => {
                if !doc.contains_key(table) {
                    add_table(&mut doc, table);
                }
                let Some(table) = doc.get_mut(table).and_then(|t| t.as_table_like_mut()) else {
                    return Err(format!("`{table}` is not a table"));
                };
                match table.get_mut(name) {
                    // In place, so the comments above the key stay with it.
                    Some(old) => *old = toml_edit::Item::Value(item(to)),
                    None => {
                        table.insert(name, toml_edit::Item::Value(item(to)));
                    }
                }
            }
            None => {
                if let Some(table) = doc.get_mut(table).and_then(|t| t.as_table_like_mut()) {
                    table.remove(name);
                }
            }
        }
    }
    Ok(doc.to_string())
}

/// Adds an empty `[name]` at the end. Comments after the last key of the file, such as the starter
/// file's commented-out settings, stay above it, so they keep their place at the end of what was
/// there.
fn add_table(doc: &mut toml_edit::DocumentMut, name: &str) {
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    let mut table = toml_edit::Table::new();
    if !trailing.is_empty() {
        table.decor_mut().set_prefix(trailing);
        doc.set_trailing("");
    }
    doc.insert(name, toml_edit::Item::Table(table));
}

fn item(to: &Setting) -> toml_edit::Value {
    match to {
        Setting::Text(text) => text.as_str().into(),
        Setting::Flag(on) => (*on).into(),
        Setting::Number(n) => (*n).into(),
    }
}

fn parse(text: &str) -> Result<toml_edit::DocumentMut, String> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| format!("it does not parse: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU: Key<'static> = Key {
        table: "reserve",
        name: "cpu",
    };
    const INSIGHTS: Key<'static> = Key {
        table: "general",
        name: "show-insights",
    };

    #[test]
    fn a_set_keeps_comments_and_other_keys_and_adds_a_missing_table() {
        let text = "# mine\n[reserve]\n# left free\ncpu = \"25%\"\nmemory = \"8GiB\"\n";
        let out = edited(
            text,
            &[
                Edit {
                    key: CPU,
                    to: Some(Setting::Text("50%".into())),
                },
                Edit {
                    key: INSIGHTS,
                    to: Some(Setting::Flag(false)),
                },
            ],
        )
        .expect("edited");
        assert!(
            out.starts_with("# mine\n[reserve]\n# left free\ncpu = \"50%\"\n"),
            "{out}"
        );
        assert!(out.contains("memory = \"8GiB\""), "{out}");
        assert!(out.contains("[general]\nshow-insights = false\n"), "{out}");
        assert_eq!(value(&out, CPU), Ok(Some(Setting::Text("50%".into()))));
        assert_eq!(value(&out, INSIGHTS), Ok(Some(Setting::Flag(false))));
    }

    #[test]
    fn a_removal_drops_only_that_key_and_one_of_a_missing_table_changes_nothing() {
        let text = "[reserve]\ncpu = \"10%\"\nmemory = \"8GiB\"\n";
        let out = edited(text, &[Edit { key: CPU, to: None }]).expect("edited");
        assert_eq!(out, "[reserve]\nmemory = \"8GiB\"\n");
        let none = edited(
            "",
            &[Edit {
                key: INSIGHTS,
                to: None,
            }],
        )
        .expect("edited");
        assert_eq!(none, "");
    }

    #[test]
    fn the_starter_file_of_comments_only_sets_nothing_and_takes_a_table() {
        let text = "# [reserve]\n# cpu = \"25%\"\n";
        assert_eq!(value(text, CPU), Ok(None));
        let out = edited(
            text,
            &[Edit {
                key: Key {
                    table: "retention",
                    name: "max-pass-bytes",
                },
                to: Some(Setting::Number(2 << 30)),
            }],
        )
        .expect("edited");
        assert!(out.starts_with(text), "{out}");
        assert!(
            out.ends_with("[retention]\nmax-pass-bytes = 2147483648\n"),
            "{out}"
        );
    }

    #[test]
    fn text_that_is_not_toml_or_a_value_of_another_kind_is_an_error() {
        assert!(
            value("[reserve", CPU)
                .expect_err("broken")
                .contains("does not parse")
        );
        let array = value("[reserve]\ncpu = [1]\n", CPU).expect_err("array");
        assert!(array.contains("`reserve.cpu` is not"), "{array}");
        let not_table = edited(
            "reserve = 3\n",
            &[Edit {
                key: CPU,
                to: Some(Setting::Text("1".into())),
            }],
        );
        assert!(
            not_table
                .expect_err("not a table")
                .contains("is not a table")
        );
    }

    #[test]
    fn a_value_shows_as_toml_writes_it() {
        assert_eq!(Setting::Text("25%".into()).to_string(), "\"25%\"");
        assert_eq!(Setting::Flag(true).to_string(), "true");
        assert_eq!(Setting::Number(7).to_string(), "7");
    }
}
