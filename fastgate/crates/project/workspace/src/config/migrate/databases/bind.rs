//! The targets: each `database` becomes an entry of `resources`, in the same place.

use super::super::layout::{Old, Role, comments_of};
use super::definition::Definition;
use super::{Pools, pool_name};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

/// The resources a target has when it names none: its boundary file's own, or every boundary's.
#[derive(Default)]
pub(super) struct Shared {
    all: Vec<String>,
    by_file: BTreeMap<PathBuf, Vec<String>>,
    width: Option<Item>,
    width_by_file: BTreeMap<PathBuf, Item>,
}

impl Shared {
    fn width<'a>(&'a self, target: &'a dyn TableLike, file: &Path) -> Option<&'a Item> {
        let own = width(target).or_else(|| self.width_by_file.get(file));
        own.or(self.width.as_ref())
    }
}

/// What a table says of the workers: an old number, or whether there may be more than one.
fn width(table: &dyn TableLike) -> Option<&Item> {
    table.get("threads").or_else(|| table.get("parallel"))
}

pub(super) fn boundaries(docs: &[(&Old, DocumentMut)]) -> Result<Shared, String> {
    let mut shared = Shared::default();
    for (file, doc) in docs {
        let shown = file.path.display();
        let every = doc.get("boundaries").and_then(Item::as_table_like);
        for level in [Some(doc.as_table() as &dyn TableLike), every]
            .into_iter()
            .flatten()
        {
            for key in ["database", "worker-urls-env"] {
                // A `[database.<name>]` left the project file before, so this is a setting.
                if level.contains_key(key) {
                    return Err(format!(
                        "{shown}: `{key}` is set for every target of a boundary; set it in each target first"
                    ));
                }
            }
        }
        if let Some(own) = doc.get("resources") {
            shared
                .by_file
                .insert(file.path.clone(), names(own, &shown.to_string())?);
        }
        if let Some(all) = doc.get("boundaries").and_then(|all| all.get("resources")) {
            shared.all = names(all, &shown.to_string())?;
        }
        if let Some(own) = width(doc.as_table()) {
            shared.width_by_file.insert(file.path.clone(), own.clone());
        }
        if let Some(all) = every.and_then(width) {
            shared.width = Some(all.clone());
        }
    }
    Ok(shared)
}

fn names(item: &Item, shown: &str) -> Result<Vec<String>, String> {
    let list = item.as_array().and_then(|list| {
        let texts = list.iter().map(|entry| entry.as_str().map(str::to_owned));
        texts.collect::<Option<Vec<String>>>()
    });
    list.ok_or_else(|| format!("{shown}: `resources` is no list of names"))
}

/// Rewrites one file's targets. Gives the databases of which each test gets its own copy.
pub(super) fn targets(
    doc: &mut DocumentMut,
    file: &Old,
    shared: &Shared,
    databases: &BTreeMap<String, Definition>,
    pools: &mut Pools,
) -> Result<Vec<String>, String> {
    let mut copies = Vec::new();
    let Some(all) = doc.get_mut("target").and_then(Item::as_table_like_mut) else {
        return Ok(copies);
    };
    for (name, item) in all.iter_mut() {
        let at = format!("{}: `target.{}`", file.path.display(), name.get());
        let Some(target) = item.as_table_like() else {
            continue;
        };
        let Some(database) = target.get("database") else {
            continue;
        };
        let database = database
            .as_str()
            .ok_or_else(|| format!("{at}: `database` is no name"))?;
        if !databases.contains_key(database) {
            return Err(format!(
                "{at} names `{database}`, and no file here defines it"
            ));
        }
        if file.role == Role::Main || file.role == Role::Include {
            return Err(format!(
                "{at} is outside a boundary file; run `fastgate config migrate` first"
            ));
        }
        let workers = match target.get("worker-urls-env") {
            None => None,
            Some(variable) => {
                let width = shared.width(target, &file.path);
                Some(pool(width, variable, database, &at, pools)?)
            }
        };
        let resource = match workers {
            None => {
                copies.push(database.to_owned());
                database.to_owned()
            }
            Some(count) => pool_name(database, count),
        };
        let mut list = match target.get("resources") {
            Some(own) => names(own, &at)?,
            None => shared
                .by_file
                .get(&file.path)
                .unwrap_or(&shared.all)
                .clone(),
        };
        if !list.contains(&resource) {
            list.push(resource);
        }
        let Item::Table(table) = item else {
            return Err(format!(
                "{at} is an inline table; write it as `[target.{}]`",
                name.get()
            ));
        };
        rewrite(table, list);
    }
    Ok(copies)
}

/// The most workers that the broker gives a server each.
const MOST_WORKERS: u32 = 15;

/// The most workers a target starts, whose servers and the runner's become one resource.
fn pool(
    width: Option<&Item>,
    variable: &Item,
    database: &str,
    at: &str,
    pools: &mut Pools,
) -> Result<u32, String> {
    let count = match width.and_then(Item::as_value) {
        None | Some(Value::Boolean(_)) => {
            let alone = width.and_then(Item::as_bool) == Some(false);
            if alone { 1 } else { MOST_WORKERS }
        }
        Some(number) => number
            .as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{at}: its `threads` is no number of threads"))?,
    };
    let variable = variable.as_str().unwrap_or_default().to_owned();
    let held = pools
        .entry((database.to_owned(), count))
        .or_insert_with(|| variable.clone());
    if *held != variable {
        return Err(format!(
            "{at} puts the worker URLs in `{variable}`, and another target with {count} workers in `{held}`; use one name"
        ));
    }
    Ok(count)
}

/// Puts `resources` where `database` or the old list stood, with the comments of every key it
/// replaces.
fn rewrite(table: &mut Table, list: Vec<String>) {
    let own = table.contains_key("resources");
    let place = if own { "resources" } else { "database" };
    let names: Vec<String> = table.iter().map(|(name, _)| name.to_owned()).collect();
    let mut entries = Vec::new();
    let mut above = String::new();
    for name in &names {
        let (key, item) = table.remove_entry(name).expect("a key it has");
        if ["database", "worker-urls-env"].contains(&name.as_str()) && name != place {
            let value = item.as_value().map(Value::decor);
            let beside = value
                .map(|decor| comments_of(decor.suffix()))
                .unwrap_or_default();
            for comment in comments_of(key.leaf_decor().prefix())
                .into_iter()
                .chain(beside)
            {
                above.push_str(&format!("{comment}\n"));
            }
            continue;
        }
        entries.push((key, item));
    }
    for (key, item) in entries {
        if key.get() != place {
            table.insert_formatted(&key, item);
            continue;
        }
        let mut new = toml_edit::Key::new("resources").with_leaf_decor(key.leaf_decor().clone());
        let prefix = key.leaf_decor().prefix().and_then(|raw| raw.as_str());
        let prefix = format!("{above}{}", prefix.unwrap_or_default());
        new.leaf_decor_mut().set_prefix(prefix);
        let mut value = match item.into_value() {
            Ok(Value::Array(held)) => held,
            Ok(other) => {
                let mut array = Array::new();
                *array.decor_mut() = other.decor().clone();
                array
            }
            Err(_) => Array::new(),
        };
        for name in &list {
            if !value.iter().any(|held| held.as_str() == Some(name)) {
                value.push(name.as_str());
            }
        }
        table.insert_formatted(&new, Item::Value(Value::Array(value)));
    }
}
