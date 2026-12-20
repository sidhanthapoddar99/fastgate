//! What stays general: the settings left in an old targets file join the project file, an include
//! with nothing left in it goes with its entry in `include`, and `min-version` is raised.

use super::moving::Moving;
use super::text::{block, comments, unplaced};
use super::{Old, Project, Role, text};
use crate::select::matcher::project_glob;
use fastgate_base::version::parse_semver;
use std::path::Path;
use toml_edit::{DocumentMut, Item, RawString, Table, Value};

type Docs<'a> = [(&'a Old, Option<DocumentMut>)];

/// Settles the files that keep something, and gives the paths of those that go.
pub(super) fn settle<'a>(
    docs: &mut Docs<'a>,
    moving: &mut Moving,
    project: &Project<'_>,
) -> Result<Vec<&'a Path>, String> {
    let mut gone = Vec::new();
    let (main, rest) = docs.split_first_mut().expect("the project file");
    let main = main.1.as_mut().expect("the project file was read");
    for (file, doc) in rest {
        let Some(doc) = doc else {
            gone.push(file.path.as_path());
            continue;
        };
        if file.role == Role::Targets {
            absorb(main, doc, &file.path)?;
        }
        if !doc.is_empty() || (file.role == Role::Include && held_nothing(file)) {
            continue;
        }
        if moving.took_head(&file.path) || doc.trailing().as_str().is_some() {
            orphaned(moving, file, doc);
        }
        gone.push(file.path.as_path());
    }
    prune_includes(main, &gone);
    raise_min_version(main, project.version)?;
    Ok(gone)
}

/// The file set nothing to begin with, so nothing of it moved and it stays.
fn held_nothing(file: &Old) -> bool {
    let doc = file.text.parse::<DocumentMut>();
    doc.is_ok_and(|doc| doc.is_empty())
}

/// Keeps the comments of a file that goes, apart from what moved with its tables.
fn orphaned(moving: &mut Moving, file: &Old, doc: &DocumentMut) {
    let head = text::head(&file.text);
    let trailing = doc.trailing().as_str().unwrap_or_default();
    if moving.took_head(&file.path) && !head.trim().is_empty() {
        moving.orphans.push(head.to_owned());
    }
    let trailing = block(&comments(Some(&RawString::from(trailing))));
    if !trailing.is_empty() {
        moving.orphans.push(trailing);
    }
}

/// Moves what is left in a file of `.fastgate/targets/`, such as a rule or a step, into the
/// project file. A setting both hold is refused.
fn absorb(main: &mut DocumentMut, doc: &mut DocumentMut, from: &Path) -> Result<(), String> {
    let names: Vec<String> = doc.iter().map(|(name, _)| name.to_owned()).collect();
    for name in names {
        let (key, mut item) = doc.remove_entry(&name).expect("a key it has");
        match &mut item {
            Item::Table(table) => unplaced(table),
            Item::ArrayOfTables(tables) => tables.iter_mut().for_each(unplaced),
            _ => {}
        }
        match (main.get_mut(&name), item) {
            (None, item) => {
                main.insert_formatted(&key, item);
            }
            (Some(Item::ArrayOfTables(held)), Item::ArrayOfTables(more)) => {
                more.into_iter().for_each(|table| held.push(table));
            }
            (Some(Item::Table(held)), Item::Table(more)) => merge(held, more, &name, from)?,
            _ => {
                return Err(format!(
                    "{}: `{name}` is in the project file too",
                    from.display()
                ));
            }
        }
    }
    Ok(())
}

fn merge(held: &mut Table, mut more: Table, at: &str, from: &Path) -> Result<(), String> {
    let names: Vec<String> = more.iter().map(|(name, _)| name.to_owned()).collect();
    for name in names {
        let (key, item) = more.remove_entry(&name).expect("a key it has");
        if held.contains_key(&name) {
            let shown = from.display();
            return Err(format!("{shown}: `{at}.{name}` is in the project file too"));
        }
        held.insert_formatted(&key, item);
    }
    Ok(())
}

/// Takes each entry out of `include` whose every file went.
fn prune_includes(main: &mut DocumentMut, gone: &[&Path]) {
    let Some(general) = main.get_mut("general").and_then(Item::as_table_like_mut) else {
        return;
    };
    let Some(include) = general.get_mut("include").and_then(Item::as_array_mut) else {
        return;
    };
    let went = |entry: &str| {
        let Ok(glob) = project_glob(entry) else {
            return false;
        };
        let glob = glob.compile_matcher();
        gone.iter().any(|path| glob.is_match(path))
    };
    // A glob that still names a file that stays keeps its entry: a glob with no wildcard names one
    // file, and one with a wildcard is there for files to come.
    let plain = |entry: &str| !entry.contains(['*', '?', '[', '{']);
    include.retain(|entry| {
        entry
            .as_str()
            .is_none_or(|entry| !(plain(entry) && went(entry)))
    });
    if let Some(first) = include.get_mut(0).map(Value::decor_mut)
        && first.prefix().and_then(RawString::as_str) == Some(" ")
    {
        first.set_prefix("");
    }
    if include.is_empty() {
        let own = general
            .get("include")
            .map(Item::to_string)
            .unwrap_or_default();
        if !own.contains('#') {
            general.remove("include");
        }
    }
    let empty = general.is_empty();
    let commented = main.get("general").map(Item::to_string);
    if empty && commented.is_none_or(|text| !text.contains('#')) {
        main.remove("general");
    }
}

/// Whether `held`, a `min-version`, names a release older than the oldest config this one reads.
pub(in crate::config::migrate) fn older_than_read(held: &Item) -> bool {
    let oldest = parse_semver(crate::config::load::OLDEST_CONFIG);
    held.as_str()
        .and_then(parse_semver)
        .is_some_and(|written| Some(written) < oldest)
}

/// Readers predating the new layout would miss some of the project's inputs.
pub(in crate::config::migrate) fn raise_min_version(
    main: &mut DocumentMut,
    version: Option<&str>,
) -> Result<(), String> {
    let Some(version) = version else {
        return Ok(());
    };
    if !main.contains_key("general") {
        main.insert("general", Item::Table(Table::new()));
    }
    let general = main["general"]
        .as_table_like_mut()
        .ok_or("general must be a table")?;
    let Some(item) = general.get_mut("min-version") else {
        general.insert("min-version", toml_edit::value(version));
        return Ok(());
    };
    let held = item.as_value_mut().ok_or("min-version must be a version")?;
    if held.as_str().and_then(parse_semver) < parse_semver(version) {
        let decor = held.decor().clone();
        *held = version.into();
        *held.decor_mut() = decor;
    }
    Ok(())
}
