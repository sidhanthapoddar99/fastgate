//! Git cannot see a local tag move. Verify each bound leaf once and project
//! missing evidence onto the automatic targets that execute that leaf.

use super::unseen::{Seen, Sight};
use crate::commands::run::{Stands, keyed_leaf};
use fastgate_base::fs::claimed::Claimed;
use fastgate_run::verdict_cache::{Run, Scope};
use fastgate_store::Home;
use fastgate_workspace::{
    config::{Loaded, Reuse},
    git::Repo,
    select::{Changes, Reason, SelectionKind, Why},
};
use std::collections::{BTreeMap, BTreeSet};

type Routes<'a> = BTreeMap<&'a str, Vec<&'a str>>;

fn routes<'a>(loaded: &'a Loaded, limit: Option<&[String]>) -> Routes<'a> {
    let mut routes = Routes::new();
    for name in loaded.config.runs.keys() {
        if limit.map_or_else(
            || loaded.config.model.targets[name].selection == SelectionKind::OptIn,
            |names| !names.contains(name),
        ) {
            continue;
        }
        for leaf in loaded.config.graph.leaves(name).unwrap_or_default() {
            let part = leaf.id.run_name();
            if !loaded.config.runs[part].resources.is_empty() {
                routes.entry(part).or_default().push(name);
            }
        }
    }
    routes
}

pub(crate) fn unproved(
    loaded: &Loaded,
    repo: &Repo,
    changes: &Changes,
    limit: Option<&[String]>,
    rust_scopes: &mut fastgate_lang_rust::cargo::Scopes,
    (sight, seen): (Sight<'_>, &mut Seen),
) -> Vec<(String, Reason)> {
    let routes = routes(loaded, limit);
    if routes.is_empty() {
        return Vec::new();
    }
    let mut selected = BTreeMap::new();
    let mut candidates = Vec::new();
    let changed = fastgate_run::verdict_cache::resource_changes(loaded, &changes.paths);
    for (&leaf, parents) in &routes {
        let resources = &loaded.config.runs[leaf].resources;
        let path = |name: &String| {
            let file = loaded.resource_path(name);
            fastgate_base::path::slashes(file).unwrap_or_else(|| file.display().to_string())
        };
        let movement = resources.iter().find_map(|name| changed.get(name).cloned());
        if movement.is_none() && parents.len() == 1 {
            candidates.push((leaf, parents[0]));
        }
        selected.insert(leaf, movement.unwrap_or_else(|| path(&resources[0])));
    }
    if !candidates.is_empty() && loaded.config.reuse != Reuse::Nothing {
        let look = || confirmed(loaded, repo, &candidates).unwrap_or_default();
        let first = seen.proved.take();
        let proved = match (sight, first) {
            (Sight::Told(_), first) => first.unwrap_or_default(),
            (_, Some(first)) => &first & &look(),
            (_, None) => look(),
        };
        for name in &proved {
            selected.remove(name.as_str());
        }
        seen.proved = Some(proved);
    }
    // A group is selected by its parent's name, but Rust narrows the leaf itself.
    for leaf in selected.keys() {
        rust_scopes.remove(*leaf);
    }
    reasons(&routes, selected)
}

fn reasons(routes: &Routes<'_>, selected: BTreeMap<&str, String>) -> Vec<(String, Reason)> {
    let mut out = Vec::new();
    for (leaf, path) in selected {
        for parent in &routes[leaf] {
            out.push((
                parent.to_string(),
                Reason {
                    path: Some(path.clone()),
                    why: Why::UnverifiedInput,
                },
            ));
        }
    }
    out
}

fn confirmed(
    loaded: &Loaded,
    repo: &Repo,
    candidates: &[(&str, &str)],
) -> Option<BTreeSet<String>> {
    let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?)).ok()?;
    let dir = Claimed::open_private(home.root()).ok()?;
    crate::languages::of_project((loaded, &home, &project), None, |languages| {
        let scope = Scope {
            loaded,
            scoped: &BTreeMap::new(),
            home: &home,
            project: &project,
            run_id: "plan",
            dir: &dir,
            languages,
            shadow: false,
            repo: repo.clone(),
        };
        let asked = candidates
            .iter()
            .filter_map(|&(name, parent)| request(loaded, languages, name, parent))
            .collect();
        Some(Run::confirmed_resources(scope, asked))
    })
}

fn request(
    loaded: &Loaded,
    languages: &fastgate_run::language::Languages<'_>,
    name: &str,
    parent: &str,
) -> Option<fastgate_run::verdict_cache::Asked> {
    let above = if name == parent {
        Vec::new()
    } else {
        loaded.config.runs[parent].needs.clone()
    };
    let place = (loaded.root.as_path(), &loaded.config, languages);
    keyed_leaf((name.to_owned(), above), (&[], Stands::Outside), place)
}

/// A boundary edit can remove the last use. Narrow only when removing the resource
/// lists makes the old and new parsed documents equal. All other config edits
/// keep their existing selection, including unknown ownership and changed steps.
pub(super) fn bindings(
    loaded: &Loaded,
    repo: &Repo,
    base: &str,
    changes: &Changes,
) -> Option<super::inputs::Inputs> {
    if loaded.project.resource.is_empty()
        && !changes
            .paths
            .iter()
            .any(|p| p.starts_with(".fastgate/resources/"))
    {
        return None;
    }
    let files: Vec<_> = changes
        .paths
        .iter()
        .map(String::as_str)
        .filter(|p| {
            fastgate_workspace::config::load::boundary_file::name_of(std::path::Path::new(p))
                .is_some()
        })
        .collect();
    let old = repo.declarations_at(base, &files)?;
    let mut affected = super::inputs::Inputs::new();
    for (path, before) in files.into_iter().zip(old) {
        let bytes = loaded.loaded_bytes(&loaded.root.join(path))?;
        let (old, left) = without_bindings(&before)?;
        let (now, right) = without_bindings(std::str::from_utf8(bytes).ok()?)?;
        if old != now || left == right {
            return None;
        }
        let owners = changed_owners(loaded, &left, &right);
        affected.insert(path.to_owned(), owners);
    }
    Some(affected)
}

fn changed_owners(
    loaded: &Loaded,
    left: &BTreeMap<String, toml::Value>,
    right: &BTreeMap<String, toml::Value>,
) -> BTreeSet<String> {
    let mut owners = BTreeSet::new();
    let changed = left
        .iter()
        .filter_map(|(name, prior)| (right.get(name) != Some(prior)).then_some(name.as_str()))
        .collect::<BTreeSet<_>>();
    for parent in loaded.config.runs.keys() {
        let leaves = loaded.config.graph.leaves(parent).unwrap_or_default();
        if leaves
            .iter()
            .any(|leaf| changed.contains(leaf.id.run_name()))
        {
            owners.insert(parent.clone());
        }
    }
    owners
}

fn without_bindings(text: &str) -> Option<(toml::Table, BTreeMap<String, toml::Value>)> {
    let mut doc: toml::Table = toml::from_str(text).ok()?;
    let default = doc
        .remove("resources")
        .unwrap_or_else(|| toml::Value::Array(Vec::new()));
    let mut lists = BTreeMap::new();
    for (name, target) in doc.get_mut("target")?.as_table_mut()?.iter_mut() {
        let own = target.as_table_mut()?.remove("resources");
        lists.insert(name.clone(), own.unwrap_or_else(|| default.clone()));
    }
    Some((doc, lists))
}
