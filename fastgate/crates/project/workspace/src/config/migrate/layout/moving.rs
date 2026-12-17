//! What leaves the old files: the boundaries, the targets and the ignore list, each with its
//! comments, and the new files made of them.

use super::settings::{FILE_WORD, LISTS, List, SETTINGS_WORD, Settings};
use super::text::{
    Commented, around, as_table, block, comments, items, listed, one_per_line, unplaced,
};
use super::{Old, Project, Role, paths, text};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml_edit::{Decor, DocumentMut, Item, Key, RawString, Table, Value};

/// One boundary or target as its old files define it.
#[derive(Debug)]
pub(super) struct Moved {
    pub name: String,
    pub table: Table,
    /// Every file that defines it is in `.fastgate/targets/`, which made a target `opt-in`.
    in_folder: bool,
}

#[derive(Debug, Default)]
pub(super) struct Moving {
    boundaries: Vec<Moved>,
    targets: Vec<Moved>,
    /// The settings files, by boundary.
    settings: BTreeMap<String, Settings>,
    ignored: Vec<Commented>,
    ignored_below: Vec<String>,
    /// Comments that belong to no one thing that moved. They end up at the end of the project file.
    pub orphans: Vec<String>,
    /// Files whose opening comments stood above something that moved.
    heads: BTreeSet<PathBuf>,
    /// `[boundaries]` sets `selection`, so a target's own `default` says something.
    pub selection_inherited: bool,
}

impl Moving {
    pub(super) fn is_empty(&self) -> bool {
        self.boundaries.is_empty() && self.targets.is_empty() && self.ignored.is_empty()
    }

    pub(super) fn took_head(&self, file: &Path) -> bool {
        self.heads.contains(file)
    }

    /// Reads one settings file. The boundary is its folder's name.
    pub(super) fn settings(&mut self, file: &Old) -> Result<(), String> {
        let shown = file.path.display();
        let folder = file.path.parent().and_then(Path::file_name);
        let name = folder.and_then(|name| name.to_str()).unwrap_or_default();
        let read = Settings::read(&file.text).map_err(|why| format!("{shown}: {why}"))?;
        self.settings.insert(name.to_owned(), read);
        Ok(())
    }

    /// Takes what moves out of one file.
    pub(super) fn take(
        &mut self,
        doc: &mut DocumentMut,
        file: &Old,
        role: Role,
    ) -> Result<(), String> {
        let head = text::head(&file.text);
        let inherits = doc.get("boundaries").and_then(|all| all.get("selection"));
        self.selection_inherited |= inherits.is_some();
        for kind in ["boundary", "target"] {
            let Some((key, item)) = doc.remove_entry(kind) else {
                continue;
            };
            let own = comments(key.leaf_decor().prefix());
            let Some(mut all) = as_table(item, own) else {
                return Err(format!("{}: `{kind}` is no table", file.path.display()));
            };
            let around_all = block(&around(all.decor()));
            if !around_all.is_empty() {
                self.orphans.push(around_all);
            }
            let names: Vec<String> = all.iter().map(|(name, _)| name.to_owned()).collect();
            for name in names {
                let (key, item) = all.remove_entry(&name).expect("a key it has");
                let inline = item.is_value();
                let own = if inline {
                    around(key.leaf_decor())
                } else {
                    Vec::new()
                };
                let mut table = as_table(item, own).ok_or_else(|| {
                    format!("{}: `{kind}.{name}` is no table", file.path.display())
                })?;
                self.without_head(&mut table, file, head);
                unplaced(&mut table);
                let into = match kind {
                    "boundary" => &mut self.boundaries,
                    _ => &mut self.targets,
                };
                join(into, name, table, role == Role::Targets, kind)?;
            }
        }
        self.take_ignored(doc, file, head)
    }

    /// The comments that open a file stay with it and do not follow the first table in it.
    fn without_head(&mut self, table: &mut Table, file: &Old, head: &str) {
        let prefix = table.decor().prefix().and_then(RawString::as_str);
        let Some(rest) = prefix.and_then(|prefix| prefix.strip_prefix(head)) else {
            return;
        };
        if head.is_empty() || self.heads.contains(&file.path) {
            return;
        }
        let rest = rest.to_owned();
        table.decor_mut().set_prefix(rest);
        self.heads.insert(file.path.clone());
    }

    fn take_ignored(
        &mut self,
        doc: &mut DocumentMut,
        file: &Old,
        head: &str,
    ) -> Result<(), String> {
        let Some((key, item)) = doc.remove_entry("ignore") else {
            return Ok(());
        };
        let shown = file.path.display();
        let array = item.as_array();
        let array = array.ok_or_else(|| format!("{shown}: `ignore` is no list"))?;
        let list = items(array).ok_or_else(|| format!("{shown}: `ignore` holds no text"))?;
        let prefix = key.leaf_decor().prefix().and_then(RawString::as_str);
        let prefix = prefix.unwrap_or_default();
        let own = match prefix.strip_prefix(head).filter(|_| !head.is_empty()) {
            Some(rest) => {
                self.heads.insert(file.path.clone());
                rest
            }
            None => prefix,
        };
        let mut above = comments(Some(&RawString::from(own)));
        above.extend(comments(array.decor().suffix()));
        for item in list.0 {
            above.extend(item.above);
            let lines = paths::lines(&item.text).map_err(|why| format!("{shown}: {why}"))?;
            for text in lines {
                let above = std::mem::take(&mut above);
                self.ignored.push(Commented { above, text });
            }
        }
        self.ignored_below.extend(above);
        self.ignored_below.extend(list.1);
        Ok(())
    }

    /// The text of `.fastgate/.fastignore`, when the project left anything out.
    pub(super) fn fastignore(&self) -> Option<String> {
        if self.ignored.is_empty() && self.ignored_below.is_empty() {
            return None;
        }
        let mut text = String::new();
        for line in &self.ignored {
            text.push_str(&block(&line.above));
            text.push_str(&line.text);
            text.push('\n');
        }
        text.push_str(&block(&self.ignored_below));
        Some(text)
    }

    /// Each boundary's file as text, by the boundary's name.
    pub(super) fn boundaries(
        &mut self,
        project: &Project<'_>,
    ) -> Result<Vec<(String, String)>, String> {
        let mut files = BTreeMap::new();
        for boundary in std::mem::take(&mut self.boundaries) {
            let settings = self.settings.remove(&boundary.name).unwrap_or_default();
            let lower = boundary.name.to_lowercase();
            let name = boundary.name.clone();
            let doc = with_settings(boundary, settings, project)?;
            if let Some((other, _)) = files.insert(lower, (name.clone(), doc)) {
                return Err(format!(
                    "boundaries `{other}` and `{name}` differ only in case, so some disks cannot \
                     hold a file for each; rename one first"
                ));
            }
        }
        if let Some(name) = self.settings.keys().next() {
            return Err(format!(
                ".fastgate/boundaries/{name}/settings: no `[boundary.{name}]` reads it"
            ));
        }
        for target in std::mem::take(&mut self.targets) {
            let (boundary, target) = self.tested(target)?;
            let found = files.values_mut().find(|(name, _)| *name == boundary);
            let Some((_, doc)) = found else {
                let name = &target.name;
                return Err(format!(
                    "target `{name}` tests `{boundary}`, and no `[boundary.{boundary}]` is declared"
                ));
            };
            let selects = doc.get("selection").is_some() || self.selection_inherited;
            put_target(doc, target, selects);
        }
        let text = |doc: DocumentMut| doc.to_string().trim_start_matches('\n').to_owned();
        Ok(files
            .into_values()
            .map(|(name, doc)| (name, text(doc)))
            .collect())
    }

    /// The boundary a target names, and the target without the key, which its file now says.
    fn tested(&self, mut target: Moved) -> Result<(String, Moved), String> {
        let Some((key, item)) = target.table.remove_entry("boundary") else {
            return Err(format!("target `{}` names no boundary", target.name));
        };
        let Some(boundary) = item.as_str().map(str::to_owned) else {
            return Err(format!("target `{}`: its boundary is no name", target.name));
        };
        let mut own = around(key.leaf_decor());
        own.extend(
            item.as_value()
                .map(|v| around(v.decor()))
                .unwrap_or_default(),
        );
        if !own.is_empty() {
            let held = target.table.decor().prefix().and_then(RawString::as_str);
            let prefix = format!("{}{}", held.unwrap_or_default(), block(&own));
            target.table.decor_mut().set_prefix(prefix);
        }
        Ok((boundary, target))
    }
}

/// Adds a table to the ones of its kind. A second file's keys join the first one's; a key in both
/// is refused, as fastgate 0.3.2 did.
fn join(
    into: &mut Vec<Moved>,
    name: String,
    table: Table,
    in_folder: bool,
    kind: &str,
) -> Result<(), String> {
    let Some(held) = into.iter_mut().find(|held| held.name == name) else {
        into.push(Moved {
            name,
            table,
            in_folder,
        });
        return Ok(());
    };
    held.in_folder &= in_folder;
    let more = table.decor().prefix().and_then(RawString::as_str);
    let prefix = held.table.decor().prefix().and_then(RawString::as_str);
    let prefix = format!("{}{}", prefix.unwrap_or_default(), more.unwrap_or_default());
    held.table.decor_mut().set_prefix(prefix);
    for (key, item) in entries(table) {
        if held.table.contains_key(&key) {
            return Err(format!("`{kind}.{name}.{}` is set twice", key.get()));
        }
        held.table.insert_formatted(&key, item);
    }
    Ok(())
}

fn entries(mut table: Table) -> Vec<(Key, Item)> {
    let names: Vec<String> = table.iter().map(|(name, _)| name.to_owned()).collect();
    let entries = names.iter().filter_map(|name| table.remove_entry(name));
    entries.collect()
}

/// The boundary's file: its keys at the top, each pointer replaced by what the settings file held.
fn with_settings(
    boundary: Moved,
    mut settings: Settings,
    project: &Project<'_>,
) -> Result<DocumentMut, String> {
    let name = &boundary.name;
    let at = format!(".fastgate/boundaries/{name}/settings");
    let mut above = block(&around(boundary.table.decor()));
    if !above.is_empty() {
        above.push('\n');
    }
    let mut doc = DocumentMut::new();
    for (mut key, mut item) in entries(boundary.table) {
        let name = key.get().to_owned();
        let missing = || {
            format!(
                "{at} has no `{name}`, which `[boundary.{}]` reads there",
                boundary.name
            )
        };
        match item.as_str() {
            Some(FILE_WORD) => {
                let mut list = settings.lists.remove(&name).ok_or_else(missing)?;
                let own = std::mem::take(&mut list.above);
                item = globs(list, project).map_err(|why| format!("{at}: {why}"))?;
                add_above(&mut key, &own);
            }
            Some(SETTINGS_WORD) => {
                let held = settings.values.remove(&name).ok_or_else(missing)?;
                item = Item::Value(value(&held.text));
                add_above(&mut key, &held.above);
            }
            _ => {}
        }
        if LISTS.contains(&name.as_str()) {
            one_per_line(&mut item);
        }
        let held = key.leaf_decor().prefix().and_then(RawString::as_str);
        let prefix = format!(
            "{above}{}",
            held.unwrap_or_default().trim_start_matches('\n')
        );
        above.clear();
        if item.is_value() {
            key.leaf_decor_mut().set_prefix(prefix);
        } else if let Some(table) = item.as_table_mut().filter(|_| !prefix.is_empty()) {
            let held = table.decor().prefix().and_then(RawString::as_str);
            let held = format!("{prefix}{}", held.unwrap_or("\n"));
            table.decor_mut().set_prefix(held);
        }
        doc.insert_formatted(&key, item);
    }
    let left = settings
        .lists
        .into_keys()
        .chain(settings.values.into_keys())
        .next();
    match left {
        Some(key) => Err(format!(
            "{at} sets `{key}`, which `[boundary.{}]` does not read there",
            boundary.name
        )),
        None => Ok(doc),
    }
}

fn add_above(key: &mut Key, own: &[String]) {
    let held = key.leaf_decor().prefix().and_then(RawString::as_str);
    let prefix = format!("{}{}", held.unwrap_or_default(), block(own));
    key.leaf_decor_mut().set_prefix(prefix);
}

/// A section's lines as a list of globs, one per line.
fn globs(list: List, project: &Project<'_>) -> Result<Item, String> {
    let mut items = Vec::new();
    for line in list.lines {
        let mut above = line.above;
        let globs = paths::globs(&line.text, project.on_disk);
        for text in globs.map_err(|why| format!("`{}`: {why}", line.text))? {
            let above = std::mem::take(&mut above);
            items.push(Commented { above, text });
        }
    }
    let mut array = listed(items, &list.below);
    *array.decor_mut() = Decor::new(" ", "");
    Ok(Item::Value(Value::Array(array)))
}

/// A setting's value: TOML when it reads as TOML, such as `3` or `true`, else the text itself.
pub(super) fn value(text: &str) -> Value {
    let mut value = text.parse().unwrap_or_else(|_| Value::from(text));
    value.decor_mut().set_prefix(" ");
    value
}

/// Adds a target to its boundary's file. One that only `.fastgate/targets/` defined ran by name
/// alone unless it said otherwise, so it now says so itself; a `default` that says nothing goes.
fn put_target(doc: &mut DocumentMut, target: Moved, selects: bool) {
    let mut table = target.table;
    if target.in_folder {
        let is_default = table.get("selection").and_then(Item::as_str) == Some("default");
        if table.get("selection").is_none() {
            table.insert("selection", toml_edit::value("opt-in"));
        } else if is_default && !selects {
            let plain = table.get_key_value("selection").is_some_and(|(key, item)| {
                let value = item.as_value().map(|value| around(value.decor()));
                around(key.leaf_decor()).is_empty() && value.is_none_or(|own| own.is_empty())
            });
            if plain {
                table.remove("selection");
            }
        }
    }
    let prefix = table.decor().prefix().and_then(RawString::as_str);
    let prefix = format!("\n{}", prefix.unwrap_or_default().trim_start_matches('\n'));
    table.decor_mut().set_prefix(prefix);
    let all = doc.entry("target").or_insert_with(|| {
        let mut all = Table::new();
        all.set_implicit(true);
        Item::Table(all)
    });
    if let Some(all) = all.as_table_mut() {
        all.insert(&target.name, Item::Table(table));
    }
}
