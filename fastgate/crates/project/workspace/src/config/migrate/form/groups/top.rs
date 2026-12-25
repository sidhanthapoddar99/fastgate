//! The top of a boundary: what it is, which files it owns, and where its code lies.

use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Comment, Item, Map, Yaml};
use crate::config::keys::target::TargetDef;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::old::Old;
use crate::config::migrate::form::plan::cover::{Globs, folder};
use crate::config::migrate::form::plan::role::{Role, language, role};
use crate::config::migrate::form::plan::{Plan, Planned};

pub(in crate::config::migrate::form) fn boundary(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    boundary: &Planned<'_>,
) -> Map {
    let mut map = Map::open();
    let at = |key| ["boundary", boundary.old, key];
    let def = &boundary.def.value;
    if let Some(text) = description(draft, boundary) {
        map.put("description", text);
    }
    draft.copy(&mut map, "description", &at("description"));
    let paths = paths(draft, boundary);
    let comment = draft.comment(&at("paths"));
    map.put_with("paths", paths, comment);
    let uses = def
        .uses
        .iter()
        .filter(|name| !plan.gone.contains(&name.value.as_str()));
    let uses: Vec<_> = uses.cloned().collect();
    let uses = draft.list(&uses);
    draft.put(&mut map, "uses", uses, &at("uses"));
    if let Some(language) = boundary.language {
        map.put("language", language.word());
    }
    let roots = roots(draft.old, plan, boundary);
    match roots.as_slice() {
        [] => {}
        [root] if root.is_empty() => {
            // Without a word fastgate looks for the projects itself, and would find another one.
            if others(draft, boundary) {
                map.put("root", ".");
            }
        }
        [root] => map.put("root", root.as_str()),
        roots => {
            let main = |root: &String| {
                if root.is_empty() {
                    ".".to_owned()
                } else {
                    root.clone()
                }
            };
            map.put("root", roots.iter().map(main).collect::<Vec<_>>());
        }
    }
    if boundary.split {
        let text = format!(
            "one boundary has one language: the {} part of `{}` is `{}` now, with the same \
             `paths`. Leave out in both what the other one owns, and a change runs less",
            boundary.language.map_or("", |language| language.word()),
            boundary.old,
            boundary.name
        );
        draft.note(NoteKind::Changed, &boundary.def.source, text);
    }
    map
}

/// A `parts` target often says what the whole boundary tests.
fn description(draft: &Draft<'_>, boundary: &Planned<'_>) -> Option<String> {
    let targets = draft.old.project.target.iter();
    let mut parts = targets.filter(|(_, target)| {
        let own = target.value.boundary.as_ref();
        role(&target.value) == Role::Parts && own.is_some_and(|own| own.value == boundary.old)
    });
    let (_, first) = parts.next()?;
    first
        .value
        .description
        .clone()
        .filter(|_| parts.next().is_none())
}

/// `paths`, then what the boundary ignored, then what it took back in.
fn paths(draft: &mut Draft<'_>, boundary: &Planned<'_>) -> Yaml {
    let def = &boundary.def.value;
    let mut comment = draft
        .comment(&["boundary", boundary.old, "ignore"])
        .all_above();
    let Yaml::List(mut items) = draft.list(&def.paths) else {
        return Yaml::List(Vec::new());
    };
    let Yaml::List(ignored) = draft.list_as(&def.ignore, |glob| format!("!{glob}")) else {
        return Yaml::List(items);
    };
    add(&mut items, ignored, &mut comment);
    // What `ignore` did not leave out counts again by a line in `.fastignore`, and only by that.
    let own = Globs::new(def.ignore.iter().map(|glob| glob.value.as_str()));
    let back = def
        .include
        .iter()
        .filter(|glob| Globs::new([glob.value.as_str()]).may_meet(&own));
    let back: Vec<_> = back.cloned().collect();
    let mut comment = draft
        .comment(&["boundary", boundary.old, "include"])
        .all_above();
    if let Yaml::List(back) = draft.list(&back) {
        add(&mut items, back, &mut comment);
    }
    Yaml::List(items)
}

/// The comment of the old key goes above its first line.
fn add(items: &mut Vec<Item>, mut more: Vec<Item>, comment: &mut Comment) {
    if let Some(first) = more.first_mut() {
        let own = std::mem::replace(&mut first.comment, std::mem::take(comment));
        first.comment.join(own);
    }
    items.append(&mut more);
}

/// The folders where the boundary's code is built and its tests start, `""` for the main folder.
pub(in crate::config::migrate::form) fn roots(
    old: &Old,
    plan: &Plan<'_>,
    boundary: &Planned<'_>,
) -> Vec<String> {
    let suites = boundary.members.iter().filter(|member| !member.custom);
    let suites = suites.map(|member| code(old, &member.target.value));
    let mut roots: Vec<String> = suites.collect();
    if roots.is_empty() {
        let own = |unit: &&crate::config::migrate::form::plan::units::Unit<'_>| {
            Some(unit.language) == boundary.language && unit.files.may_meet(&boundary.files)
        };
        let units = plan.units.iter().filter(own);
        roots.extend(units.map(|unit| match unit.language {
            Language::Rust => old.workspace(&unit.root),
            _ => unit.root.clone(),
        }));
    }
    roots.sort();
    roots.dedup();
    roots
}

/// Whether the boundary holds a project of its language below the main folder.
fn others(draft: &Draft<'_>, boundary: &Planned<'_>) -> bool {
    let files: &[&str] = match boundary.language {
        Some(Language::Rust) => &["Cargo.toml"],
        Some(Language::Python) => &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "pytest.ini",
            "tox.ini",
        ],
        Some(Language::TypeScript | Language::JavaScript) => &["package.json"],
        Some(Language::Go) => &["go.mod"],
        Some(Language::C) => &["CMakeLists.txt"],
        Some(Language::CSharp) | None => &[],
    };
    let below = |path: &&String| {
        let named = path.rsplit_once('/').is_some_and(|(_, name)| {
            files.contains(&name)
                || (boundary.language == Some(Language::CSharp) && name.ends_with("proj"))
        });
        named && boundary.files.holds(path)
    };
    draft.old.paths.iter().any(|path| below(&path))
}

/// The folder where a suite runs: that of its Cargo workspace, `CMakeLists.txt` or `package.json`.
pub(super) fn root(old: &Old, def: &TargetDef) -> String {
    let cwd = def.cwd.as_ref().map_or("", |cwd| &cwd.value);
    match language(def.runner) {
        Some(Language::Rust) => {
            let manifest = def.manifest.as_ref().map_or("Cargo.toml", |m| &m.value);
            let package = manifest.rsplit_once('/').map_or("", |(folder, _)| folder);
            old.workspace(&folder(package))
        }
        Some(Language::C) => folder(def.source.as_ref().map_or("", |source| &source.value)),
        _ => folder(cwd),
    }
}

/// The folder where the code lies. A suite that runs in a copy names the real files by it.
pub(super) fn code(old: &Old, def: &TargetDef) -> String {
    let files = def
        .test_files
        .as_ref()
        .and_then(|files| files.value.root.as_ref());
    files.map_or_else(|| root(old, def), |code| folder(code))
}
