//! A group of tests that the language's own tool runs.

use super::{Leaf, top};
use crate::config::de::Sourced;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};
use crate::config::keys::target::{RunIgnored, Runner, TargetDef, WebRuntime};
use crate::config::migrate::form::braces;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::old::Old;
use crate::config::migrate::form::plan::cover::{folder, joined};
use crate::config::migrate::form::plan::role::language;
use crate::config::migrate::form::plan::{Member, Planned};

pub(super) fn write(
    draft: &mut Draft<'_>,
    boundary: &Planned<'_>,
    member: &Member<'_>,
    leaf: &mut Leaf,
) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    for (key, list) in [("packages", &def.packages), ("features", &def.features)] {
        let list = draft.list(list);
        draft.put(&mut leaf.map, key, list, &at(key));
    }
    // The old check stood in the folder of one package, and the new one starts at the workspace.
    if let Some(name) = package(draft.old, def).filter(|_| def.packages.is_empty()) {
        leaf.map.put("packages", vec![name]);
    }
    let flags = draft.list_as(&def.args, |word| braces::word(word));
    draft.put(&mut leaf.map, "flags", flags, &at("args"));
    leaf.map.put_full("programs", programs(def));
    only(draft, member, &mut leaf.map);
    match def.run_ignored {
        Some(RunIgnored::Only) => draft.put(&mut leaf.map, "ignored", "only", &at("run-ignored")),
        Some(RunIgnored::All) => draft.put(&mut leaf.map, "ignored", "all", &at("run-ignored")),
        _ => {}
    }
    files(draft, member, &mut leaf.map);
    if let Some(file) = &def.project_file {
        draft.put(
            &mut leaf.map,
            "project",
            folder(&file.value),
            &at("project-file"),
        );
    }
    let root = top::root(draft.old, def);
    if own_root(draft.old, boundary, member) || root != top::code(draft.old, def) {
        let root = if root.is_empty() {
            ".".to_owned()
        } else {
            root
        };
        leaf.map.put("root", root);
    }
    choices(member, leaf);
    lost(draft, member, leaf);
}

/// The package that a Rust target named by its `Cargo.toml` alone.
fn package(old: &Old, def: &TargetDef) -> Option<String> {
    let (folder, _) = def.manifest.as_ref()?.value.rsplit_once('/')?;
    let tree = Facts::new(&old.root);
    let workspace = tree.cargo_workspace(folder);
    let manifest = format!("{folder}/Cargo.toml");
    let one = Globs::new(std::iter::once(manifest.as_str()));
    let mut names = tree.cargo_packages(&workspace, &one).into_iter();
    names.next().filter(|_| workspace != folder)
}

/// Whether the boundary's tests start in several folders, so each group names its own.
fn own_root(old: &Old, boundary: &Planned<'_>, member: &Member<'_>) -> bool {
    let mine = top::code(old, &member.target.value);
    let suites = boundary.members.iter().filter(|other| !other.custom);
    suites
        .map(|other| top::code(old, &other.target.value))
        .any(|root| root != mine)
}

/// Which of Cargo's programs run: the chosen ones, or all but the ones that are off.
fn programs(def: &TargetDef) -> Vec<String> {
    let kinds = [
        ("lib", &def.lib),
        ("bins", &def.bins),
        ("tests", &def.tests),
        ("doc", &def.doc),
    ];
    let set = |wanted: bool| {
        let kinds = kinds
            .iter()
            .filter(|(_, on)| on.as_ref().is_some_and(|on| on.value == wanted));
        kinds
            .map(|(name, _)| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    let (mut chosen, off) = (set(true), set(false));
    chosen.extend(def.test.iter().map(|test| test.value.clone()));
    if chosen.is_empty() && off.iter().any(|name| name != "doc") {
        let kinds = ["lib", "bins", "tests"].map(str::to_owned);
        return kinds
            .into_iter()
            .filter(|name| !off.contains(name))
            .collect();
    }
    chosen
}

/// The names that a test's own name must hold.
fn only(draft: &mut Draft<'_>, member: &Member<'_>, map: &mut Map) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    let prefixes = def.case_prefixes.as_ref().map(|names| names.value.clone());
    let filter = def.filter.as_ref().map(|filter| filter.value.clone());
    if prefixes.is_some() && filter.is_some() {
        let text = "`only` takes any of its names, and the old target wanted this one and a prefix \
                    too; check which tests run";
        draft.note_at(NoteKind::ByHand, &at("filter"), text);
    }
    let key = if prefixes.is_some() {
        "case-prefixes"
    } else {
        "filter"
    };
    let names: Vec<String> = prefixes.unwrap_or_else(|| filter.into_iter().collect());
    draft.put(map, "only", names, &at(key));
}

/// The test files, from the project's main folder.
fn files(draft: &mut Draft<'_>, member: &Member<'_>, map: &mut Map) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    let start = folder(def.cwd.as_ref().map_or("", |cwd| &cwd.value));
    if let Some(files) = &def.test_files {
        let root = files
            .value
            .root
            .as_ref()
            .map_or(start.clone(), |root| folder(root));
        let patterns = files.value.patterns.iter().map(|glob| joined(&root, glob));
        let patterns: Vec<_> = patterns.collect();
        draft.put(map, "files", patterns, &at("test-files"));
        return;
    }
    if matches!(
        language(def.runner),
        Some(Language::Python | Language::TypeScript)
    ) {
        let files = draft.list_as(&def.paths, |path| joined(&start, path));
        draft.put(map, "files", files, &at("paths"));
    }
}

/// What the language's file may say for all groups.
fn choices(member: &Member<'_>, leaf: &mut Leaf) {
    let def = &member.target.value;
    let mut put = |key, value: Option<Yaml>| {
        if let Some(value) = value {
            leaf.choices.insert(key, value);
        }
    };
    let on = |on: &Option<Sourced<bool>>| on.as_ref().map(|on| on.value.into());
    let profile = def.profile.as_ref().map(Yaml::from);
    match def.runner {
        Runner::Rust => {
            put("build-type", profile);
            put("target-dir", def.target_dir.as_ref().map(Yaml::from));
        }
        Runner::Vitest => {
            let bun = def
                .runtime
                .as_ref()
                .is_some_and(|r| r.value == WebRuntime::Bun);
            put("runtime", bun.then(|| "bun".into()));
        }
        Runner::Bun => {
            put("bunfig", def.bunfig.as_ref().map(Yaml::from));
            put("isolate", on(&def.isolate));
        }
        Runner::Pytest => put("split", on(&def.split)),
        Runner::Go => put("trimpath", on(&def.trimpath)),
        Runner::Cmake => {
            put("build-type", profile);
            put("preset", def.preset.as_ref().map(Yaml::from));
            put("share-compiles", on(&def.share_compiles));
            put("configure", configure(def));
        }
        Runner::Dotnet => put("build-type", profile),
        _ => {}
    }
}

fn configure(def: &TargetDef) -> Option<Yaml> {
    let flags = def.configure.iter().map(|word| braces::word(&word.value));
    let mut configure = Map::lines();
    configure.put_full("flags", flags.collect::<Vec<_>>());
    (!configure.is_empty()).then(|| configure.into())
}

fn lost(draft: &mut Draft<'_>, member: &Member<'_>, leaf: &mut Leaf) {
    let def = &member.target.value;
    let at = |key| ["target", member.old, key];
    if let Some(readers) = &def.data_readers {
        let globs: Vec<_> = readers
            .values()
            .flat_map(|globs| &globs.value)
            .cloned()
            .collect();
        let mut reads = match leaf.map.get("reads") {
            Some(Yaml::List(items)) => items.clone(),
            _ => Vec::new(),
        };
        if let Yaml::List(more) = draft.list(&globs) {
            reads.extend(more);
        }
        leaf.map.put_full("reads", reads);
        let text = "stands under `reads` now, for the whole group and not for some of its tests";
        draft.note_at(NoteKind::Changed, &at("data-readers"), text);
    }
    let text = "the group gets one database for the whole program; `ADMIN_URL` lets the tests make \
                one for each worker";
    draft.note_at(NoteKind::ByHand, &at("worker-urls-env"), text);
    draft.note_at(
        NoteKind::Dropped,
        &at("case-wrap"),
        "goes, because nothing used it",
    );
}
