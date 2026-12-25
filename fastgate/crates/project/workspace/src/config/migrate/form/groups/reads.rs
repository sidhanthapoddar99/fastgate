//! `reads` and `looks` from `.fastgate/reads.toml` and from `[[rule]] owner`. The table named the
//! files of one test program; a group names them for all of its tests, so a change can run more
//! tests than before, never fewer.

use super::Leaf;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Item, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::languages::Languages;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::Plan;
use crate::config::tree::{Entry, Table};

/// The entry for what a CMake configure reads.
const CONFIGURE: &str = "(configure)";

pub(super) fn add(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    leaves: &mut [Leaf],
    languages: &mut Languages,
) {
    let old = draft.old;
    let sections = old.reads.iter().filter_map(|node| node.table());
    for (name, section) in sections.flat_map(|table| &table.entries) {
        let Some(programs) = section.node.table() else {
            continue;
        };
        for (program, entry) in ordered(programs) {
            if name == "cmake" && program == CONFIGURE {
                configure(draft, languages.of(Language::C), entry);
            } else {
                program_reads(draft, plan, leaves, (name, program), entry);
            }
        }
    }
    owners(draft, leaves);
}

fn ordered(table: &Table) -> Vec<(&String, &Entry)> {
    let mut entries: Vec<_> = table.entries.iter().collect();
    entries.sort_by_key(|(_, entry)| match &entry.key_source {
        crate::config::tree::source::Source::File { line, .. } => *line,
        _ => 0,
    });
    entries
}

/// `reads` and `looks` of one entry, which is a list or a table of both.
fn both(draft: &mut Draft<'_>, entry: &Entry) -> [(&'static str, Vec<Item>); 2] {
    let list = |value: Yaml| match value {
        Yaml::List(items) => items,
        _ => Vec::new(),
    };
    let get = |draft: &mut Draft<'_>, key: &str| {
        let node = entry.node.table().and_then(|table| table.get(key));
        node.map_or(Vec::new(), |node| list(draft.value(node)))
    };
    let (mut reads, looks) = (get(draft, "reads"), get(draft, "looks"));
    if entry.node.table().is_none() {
        reads = list(draft.value(&entry.node));
    }
    let comment = draft.comments.take(&entry.key_source).all_above();
    if let Some(first) = reads.first_mut() {
        let own = std::mem::replace(&mut first.comment, comment);
        first.comment.join(own);
    }
    [("reads", reads), ("looks", looks)]
}

fn configure(draft: &mut Draft<'_>, file: &mut Map, entry: &Entry) {
    if file.get("configure").is_none() {
        file.put("configure", Map::lines());
    }
    let lists = both(draft, entry);
    if let Some(configure) = file.map_mut("configure") {
        for (key, items) in lists {
            append(configure, key, items);
        }
    }
}

/// Adds what `map` does not name yet to its list `key`.
fn append(map: &mut Map, key: &str, items: Vec<Item>) {
    if items.is_empty() {
        return;
    }
    let mut all = match map.take(key).map(|field| field.value) {
        Some(Yaml::List(items)) => items,
        _ => Vec::new(),
    };
    for item in items {
        if !all.iter().any(|other| other.value.same(&item.value)) {
            all.push(item);
        }
    }
    map.put(key, all);
}

fn program_reads(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    leaves: &mut [Leaf],
    (section, program): (&str, &str),
    entry: &Entry,
) {
    let lists = both(draft, entry);
    let mut into = Vec::new();
    for leaf in leaves.iter_mut().filter(|leaf| !leaf.custom) {
        let boundary = &plan.boundaries[leaf.at];
        if !boundary.language.is_some_and(|own| speaks(section, own)) || !may_run(leaf, program) {
            continue;
        }
        for (key, items) in lists.clone() {
            append(&mut leaf.map, key, items);
        }
        into.push(format!("{}.{}", boundary.name, leaf.name));
    }
    if into.is_empty() {
        let text = format!("no group of tests runs `{program}`; write these files where it runs");
        draft.note(NoteKind::ByHand, &entry.key_source, text);
    } else if program != "*" {
        let text = format!(
            "counts for every test of `{}` now, not only for `{program}`. A group of its own for \
             `{program}` keeps the others out",
            into.join("`, `")
        );
        draft.note(NoteKind::Changed, &entry.key_source, text);
    }
}

fn speaks(section: &str, language: Language) -> bool {
    match language {
        Language::Rust => section == "rust",
        Language::Go => section == "go",
        Language::C => section == "cmake",
        Language::CSharp => section == "dotnet",
        Language::Python => section == "python",
        Language::TypeScript | Language::JavaScript => section == "web",
    }
}

/// Whether the group can run the program: `cli --test integration` is one of the package `cli`.
fn may_run(leaf: &Leaf, program: &str) -> bool {
    let (Some((package, _)), Some(Yaml::List(packages))) =
        (program.split_once(" --"), leaf.map.get("packages"))
    else {
        return true;
    };
    packages.iter().any(|own| own.value.same(&package.into()))
}

/// The files of a rule count for the target that it named.
fn owners(draft: &mut Draft<'_>, leaves: &mut [Leaf]) {
    let old = draft.old;
    for rule in &old.project.rule {
        let Some(owner) = &rule.value.owner else {
            continue;
        };
        let mut globs = rule.value.paths.clone();
        globs.extend(rule.value.except.iter().map(|glob| {
            let mut glob = glob.clone();
            glob.value = format!("!{}", glob.value);
            glob
        }));
        let mine = leaves.iter_mut().find(|leaf| leaf.old == owner.value);
        let text = match mine {
            Some(leaf) => {
                if let Yaml::List(items) = draft.list(&globs) {
                    append(&mut leaf.map, "reads", items);
                }
                format!(
                    "these files stand under `reads` of `{}` now. The old rule gave them to it \
                     only when no boundary owned them, so it runs more often; better give them to \
                     a boundary",
                    owner.value
                )
            }
            None => format!("give these files to a boundary; `{}` got them so far", owner.value),
        };
        draft.note(NoteKind::ByHand, &rule.source, text);
    }
}
