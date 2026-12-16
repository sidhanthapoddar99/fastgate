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

/// `text` with the value at the dotted `path`, such as `["target", "web", "timeout"]`, set to
/// `to`, or removed with `None`. Tables on the way are made: the last as a `[target.web]` header,
/// the ones above it implicit, or inline inside an inline table. A value set in place keeps the
/// comment after it. A removal that leaves a table with nothing in it drops the table, so no
/// header stands empty, unless a comment sits above it.
pub fn edited_at(
    text: &str,
    path: &[&str],
    to: Option<toml_edit::Value>,
) -> Result<String, String> {
    let Some((last, parents)) = path.split_last() else {
        return Err("a key needs a name".to_owned());
    };
    let mut doc = parse(text)?;
    match to {
        Some(mut value) => {
            let table = made(&mut doc, parents)?;
            match table.get_mut(last) {
                Some(toml_edit::Item::Value(old)) => {
                    *value.decor_mut() = old.decor().clone();
                    *old = value;
                }
                Some(_) => return Err(format!("`{}` is a table, not a value", path.join("."))),
                None => {
                    table.insert(last, toml_edit::Item::Value(value));
                    tidy_inline(doc.as_item_mut(), parents);
                }
            }
        }
        None => removed(doc.as_item_mut(), parents, last),
    }
    Ok(doc.to_string())
}

/// An inline table that took a key is spaced as one: the old last value's trailing space would
/// stand before the new comma. A table under a header keeps its own spacing and comments.
fn tidy_inline(item: &mut toml_edit::Item, parents: &[&str]) {
    let mut at = Some(item);
    for step in parents {
        at = at.and_then(|item| item.get_mut(*step));
    }
    if let Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(table))) = at {
        table.fmt();
    }
}

/// Whether two texts set the same values, whatever their spelling and comments.
pub fn same_values(a: &str, b: &str) -> bool {
    let read = |text: &str| toml::from_str::<toml::Table>(text).ok();
    matches!((read(a), read(b)), (Some(a), Some(b)) if a == b)
}

/// The table at `parents`, made where it is missing.
fn made<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    parents: &[&str],
) -> Result<&'a mut dyn toml_edit::TableLike, String> {
    if let Some(first) = parents.first()
        && !doc.contains_key(first)
    {
        add_table(doc, first);
        if let Some(table) = doc.get_mut(first).and_then(toml_edit::Item::as_table_mut) {
            table.set_implicit(parents.len() > 1);
        }
    }
    let mut here: &mut toml_edit::Item = doc.as_item_mut();
    for (n, step) in parents.iter().enumerate() {
        let inline = matches!(here, toml_edit::Item::Value(_));
        let not_table = || format!("`{}` is not a table", parents[..=n].join("."));
        let table = here.as_table_like_mut().ok_or_else(not_table)?;
        if !table.contains_key(step) {
            table.insert(step, empty_table(inline, n + 1 < parents.len()));
        }
        here = table.get_mut(step).ok_or_else(not_table)?;
    }
    let whole = || format!("`{}` is not a table", parents.join("."));
    here.as_table_like_mut().ok_or_else(whole)
}

fn empty_table(inline: bool, implicit: bool) -> toml_edit::Item {
    if inline {
        return toml_edit::Item::Value(
            toml_edit::Value::InlineTable(toml_edit::InlineTable::new()),
        );
    }
    let mut table = toml_edit::Table::new();
    table.set_implicit(implicit);
    toml_edit::Item::Table(table)
}

/// Removes `last` under `parents`, and each table on the way that is left with nothing in it and
/// no comment above it.
fn removed(item: &mut toml_edit::Item, parents: &[&str], last: &str) {
    let Some(table) = item.as_table_like_mut() else {
        return;
    };
    let Some((step, rest)) = parents.split_first() else {
        table.remove(last);
        return;
    };
    let Some(child) = table.get_mut(step) else {
        return;
    };
    removed(child, rest, last);
    if bare(child) {
        table.remove(step);
    }
}

/// A table with no key and no comment of its own.
fn bare(item: &toml_edit::Item) -> bool {
    match item {
        toml_edit::Item::Table(t) => {
            let said = t
                .decor()
                .prefix()
                .and_then(|p| p.as_str())
                .unwrap_or_default();
            t.is_empty() && !said.contains('#')
        }
        toml_edit::Item::Value(toml_edit::Value::InlineTable(t)) => t.is_empty(),
        _ => false,
    }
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
    fn a_key_at_any_depth_goes_under_its_header_or_inside_its_inline_table() {
        let made = edited_at("", &["target", "web", "timeout"], Some("5m".into()));
        assert_eq!(made.expect("made"), "[target.web]\ntimeout = \"5m\"\n");
        let inline = "target.web = { runner = \"pytest\" }\n";
        let out = edited_at(inline, &["target", "web", "timeout"], Some("5m".into()));
        let out = out.expect("inline");
        assert!(
            out.contains("runner = \"pytest\", timeout = \"5m\""),
            "{out}"
        );
        let list: toml_edit::Value = ["a/**", "b/**"]
            .into_iter()
            .collect::<toml_edit::Array>()
            .into();
        let out = edited_at("ignore = []  # none yet\n", &["ignore"], Some(list));
        assert_eq!(
            out.expect("list"),
            "ignore = [\"a/**\", \"b/**\"]  # none yet\n"
        );
    }

    #[test]
    fn a_removal_drops_a_table_it_leaves_empty_unless_a_comment_heads_it() {
        let bare = "[test]\nthreads = 2\n[cache]\nreuse = true\n";
        let out = edited_at(bare, &["test", "threads"], None).expect("removed");
        assert_eq!(out, "[cache]\nreuse = true\n");
        let said = "# mine\n[test]\nthreads = 2\n";
        let out = edited_at(said, &["test", "threads"], None).expect("removed");
        assert_eq!(out, "# mine\n[test]\n");
        let nested = "[target.web]\ntimeout = \"5m\"\n";
        let out = edited_at(nested, &["target", "web", "timeout"], None);
        assert_eq!(out.expect("removed"), "");
    }

    #[test]
    fn two_texts_with_the_same_values_are_the_same_whatever_their_spelling() {
        assert!(same_values("a = 'x'\n", "# note\na = \"x\"\n"));
        assert!(!same_values("a = 1\n", "a = 2\n"));
        assert!(!same_values("a = [", "a = ["));
    }

    #[test]
    fn a_value_shows_as_toml_writes_it() {
        assert_eq!(Setting::Text("25%".into()).to_string(), "\"25%\"");
        assert_eq!(Setting::Flag(true).to_string(), "true");
        assert_eq!(Setting::Number(7).to_string(), "7");
    }
}
