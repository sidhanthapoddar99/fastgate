//! One `[database.<name>]` as its file has it: the values, and the comments of each key.

use super::super::layout::{Old, comments_of, file_head};
use crate::config::de::{Sink, read};
use crate::config::keys::database::DatabaseDef;
use crate::config::tree::toml_doc;
use std::collections::BTreeMap;
use toml_edit::{DocumentMut, Item, Table};

pub(super) struct Definition {
    pub name: String,
    pub values: DatabaseDef,
    /// The comments above the table's header.
    pub above: Vec<String>,
    /// The comments above, beside and inside each key's value.
    pub comments: BTreeMap<String, Vec<String>>,
}

impl Definition {
    pub(super) fn comments(&self, keys: &[&str]) -> Vec<String> {
        let found = keys.iter().filter_map(|key| self.comments.get(*key));
        found.flatten().cloned().collect()
    }
}

/// Takes every database out of one file. The comments that open the file stay in it.
pub(super) fn take(doc: &mut DocumentMut, file: &Old) -> Result<Vec<Definition>, String> {
    // A name here is a boundary's setting, which the targets' step answers for.
    if doc
        .get("database")
        .is_some_and(|item| item.as_table_like().is_none())
    {
        return Ok(Vec::new());
    }
    let Some((key, item)) = doc.remove_entry("database") else {
        return Ok(Vec::new());
    };
    let shown = file.path.display();
    let head = file_head(&file.text);
    let tree = toml_doc::parse(&file.text, &file.path);
    let tree = tree.map_err(|_| format!("{shown} is no TOML"))?;
    let mut above = comments_of(key.leaf_decor().prefix());
    let Ok(mut all) = item.into_table() else {
        return Err(format!("{shown}: `database` is no table"));
    };
    above.extend(comments_of(all.decor().prefix()));
    let mut kept_head = keeps(&mut above, head);
    let names: Vec<String> = all.iter().map(|(name, _)| name.to_owned()).collect();
    let mut found = Vec::new();
    for name in names {
        let (key, item) = all.remove_entry(&name).expect("a key it has");
        let mut own = comments_of(key.leaf_decor().prefix());
        let Ok(table) = item.into_table() else {
            return Err(format!("{shown}: `database.{name}` is no table"));
        };
        own.extend(comments_of(table.decor().prefix()));
        kept_head = kept_head || keeps(&mut own, head);
        above.append(&mut own);
        let at = format!("database.{name}");
        let sink = Sink::default();
        let node = tree.at(&["database", &name]).ok_or("a key it has")?;
        let values = read::<DatabaseDef>(node, &at, &sink);
        let Some(values) = values.filter(|_| sink.is_empty()) else {
            return Err(format!(
                "{shown}: `[{at}]` does not load as it is; run `fastgate check` first"
            ));
        };
        found.push(Definition {
            name,
            values,
            above: std::mem::take(&mut above),
            comments: by_key(table),
        });
    }
    if kept_head {
        put_head(doc, head);
    }
    Ok(found)
}

/// Whether the file's opening comments stood here. They are taken out of `above` then.
fn keeps(above: &mut Vec<String>, head: &str) -> bool {
    let head: Vec<&str> = head
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let starts = !head.is_empty()
        && above
            .iter()
            .map(String::as_str)
            .take(head.len())
            .eq(head.iter().copied());
    if starts {
        above.drain(..head.len());
    }
    starts
}

/// The opening comments go back above what now comes first in the file.
fn put_head(doc: &mut DocumentMut, head: &str) {
    let rest = doc.to_string();
    let text = format!("{head}{}", rest.trim_start_matches('\n'));
    *doc = text.parse().expect("comments above a document");
}

fn by_key(mut table: Table) -> BTreeMap<String, Vec<String>> {
    let names: Vec<String> = table.iter().map(|(name, _)| name.to_owned()).collect();
    let mut out = BTreeMap::new();
    for name in names {
        let (key, item) = table.remove_entry(&name).expect("a key it has");
        let mut alone = DocumentMut::new();
        let item = match item {
            Item::Table(mut table) => {
                table.set_position(None);
                Item::Table(table)
            }
            other => other,
        };
        alone.insert_formatted(&key, item);
        let text = alone.to_string();
        let found = super::super::scan::extract_comments(&text);
        out.insert(
            name,
            found
                .iter()
                .map(|(_, text)| text.trim_end().to_owned())
                .collect(),
        );
    }
    out
}
