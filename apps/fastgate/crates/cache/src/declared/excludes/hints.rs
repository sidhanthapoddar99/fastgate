use super::{
    Exclusions,
    git::{GitIgnored, GlobScope, enabled_for},
    store_kind,
};
use crate::{
    Unkeyable,
    declared::{covered_units, explicit, refusal},
};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_select::{Pattern, Rule};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LINK_DISCOVERY_BUDGET: Duration = Duration::from_secs(2);

/// List matching ignored files and directory boundaries without enumerating their contents.
pub fn ignored_hints(loaded: &Loaded) -> Result<Vec<String>, Unkeyable> {
    let declared = loaded
        .project
        .target
        .iter()
        .filter(|(_, target)| target.value.cache_inputs.is_some())
        .map(|(name, _)| covered_units(&loaded.compiled, &BTreeSet::from([name.as_str()])))
        .filter(|units| enabled_for(&loaded.project, units))
        .collect::<Vec<_>>();
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let repo =
        Repo::open(&loaded.root).map_err(|_| refusal("Git could not identify the project"))?;
    let root = loaded
        .root
        .canonicalize()
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    let entries = GitIgnored::entries(&repo)?;
    let mut shown = BTreeSet::new();
    let mut workspace = BTreeSet::new();
    let mut incomplete = false;
    let until = Instant::now() + LINK_DISCOVERY_BUDGET;
    for units in declared {
        let ignored = GitIgnored::new(entries.clone(), &loaded.project, &units)?;
        list(loaded, &ignored, &units, &mut shown)?;
        let exclusions =
            Exclusions::for_hints(&loaded.project.cache, &root, &repo, until, ignored.clone());
        match explicit::linked_roots(&loaded.compiled, &units, &root, until, exclusions) {
            Ok(roots) => list_workspace(&ignored, &roots, &mut workspace),
            Err(_) => incomplete = true,
        }
    }
    Ok(shown
        .iter()
        .map(|path| format!("declared input globs skip Git-ignored {path:?}"))
        .chain(
            workspace
                .difference(&shown)
                .map(|path| format!("linked workspace inputs skip Git-ignored {path:?}")),
        )
        .chain(incomplete.then(|| "some linked workspace inputs could not be listed".into()))
        .collect())
}

fn list_workspace(ignored: &GitIgnored, roots: &BTreeSet<PathBuf>, shown: &mut BTreeSet<String>) {
    for (path, &directory) in ignored.entries.iter() {
        if showable(ignored, path, directory)
            && roots
                .iter()
                .any(|root| path.starts_with(root) || directory && root.starts_with(path))
        {
            shown.insert(display_path(path, directory));
        }
    }
}

fn list(
    loaded: &Loaded,
    ignored: &GitIgnored,
    units: &BTreeSet<&str>,
    shown: &mut BTreeSet<String>,
) -> Result<(), Unkeyable> {
    let model = loaded.compiled.model();
    let reads = units.iter().flat_map(|name| &model.targets[*name].reads);
    let read_globs = GlobScope::new(&globs(reads))?;
    let rules = explicit::owner_rules(model, units)
        .map(OwnerScope::new)
        .collect::<Result<Vec<_>, _>>()?;
    for (path, &directory) in ignored.entries.iter() {
        if !showable(ignored, path, directory) {
            continue;
        }
        let text = path.to_str().expect("Git paths were decoded as UTF-8");
        if read_globs.matches(path)
            || (directory && read_globs.can_contain(path))
            || rules
                .iter()
                .any(|rule| rule.matches(path, text, directory, loaded))
        {
            shown.insert(display_path(path, directory));
        }
    }
    Ok(())
}

fn showable(ignored: &GitIgnored, path: &Path, directory: bool) -> bool {
    !fastgate_observe::forbidden(path)
        && !path.ancestors().any(|path| store_kind(path).is_some())
        && ignored.skip(path, directory)
}

fn display_path(path: &Path, directory: bool) -> String {
    let text = path.to_str().expect("Git paths were decoded as UTF-8");
    match (text, directory) {
        ("", true) => "./".into(),
        (_, true) => format!("{text}/"),
        (_, false) => text.into(),
    }
}

fn globs<'a>(patterns: impl Iterator<Item = &'a Pattern>) -> Vec<Pattern> {
    patterns
        .filter(|pattern| pattern.glob.contains(['*', '?', '[', '{', '\\']))
        .cloned()
        .collect()
}

struct OwnerScope<'a> {
    rule: &'a Rule,
    globs: GlobScope,
    subtrees: Vec<&'a Path>,
}

impl<'a> OwnerScope<'a> {
    fn new(rule: &'a Rule) -> Result<Self, Unkeyable> {
        Ok(Self {
            rule,
            globs: GlobScope::new(&globs(rule.paths.iter()))?,
            subtrees: explicit::excluded_trees(&rule.except),
        })
    }

    fn matches(&self, path: &Path, text: &str, directory: bool, loaded: &Loaded) -> bool {
        if directory {
            return self.globs.can_contain(path)
                && !self
                    .subtrees
                    .iter()
                    .any(|excluded| path.starts_with(excluded));
        }
        self.globs.matches(path)
            && loaded.compiled.rules().first(text).is_some_and(|hit| {
                std::ptr::eq(&loaded.compiled.model().rules[hit.rule], self.rule)
            })
    }
}
