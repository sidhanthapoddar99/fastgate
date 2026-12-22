use super::{
    Exclusions,
    git::{GitIgnored, enabled_for},
    is_store,
};
use crate::{
    Unkeyable,
    declared::{covered_units, explicit, refusal},
    globs::GlobScope,
};
use fastgate_workspace::config::{FastIgnore, Loaded, keys::target::CacheInputs};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Pattern, Rule};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LINK_DISCOVERY_BUDGET: Duration = Duration::from_secs(2);

/// List matching ignored files and directory boundaries without enumerating their contents.
pub fn ignored_hints(
    loaded: &Loaded,
    visible: impl Fn(&Path) -> bool,
) -> Result<Vec<String>, Unkeyable> {
    let declared = loaded
        .project
        .target
        .iter()
        .filter(|(_, target)| target.value.cache_inputs == CacheInputs::Declared)
        .flat_map(|(name, _)| covered_units(&loaded.compiled, &BTreeSet::from([name.as_str()])))
        .filter(|unit| enabled_for(&loaded.project, unit))
        .collect::<BTreeSet<_>>();
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let repo =
        Repo::open_kept(&loaded.root).map_err(|_| refusal("Git could not identify the project"))?;
    let root = fastgate_base::path::canonical(&loaded.root)
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    let rules = &loaded.project.fastignore;
    let ignored = GitIgnored::new(GitIgnored::entries(&repo)?, rules);
    let mut shown = Hints::new();
    let mut workspace = Hints::new();
    let mut incomplete = false;
    let until = Instant::now() + LINK_DISCOVERY_BUDGET;
    for unit in declared {
        list(loaded, &ignored, unit, &mut shown)?;
        let exclusions =
            Exclusions::for_hints(&loaded.project, &root, &repo, until, ignored.clone());
        match explicit::linked_roots(&loaded.compiled, unit, &root, until, exclusions) {
            Ok(roots) => list_workspace(&ignored, &roots, &mut workspace),
            Err(_) => incomplete = true,
        }
    }
    Ok(shown
        .iter()
        .filter(|(path, _)| visible(Path::new(path)))
        .map(|(path, &partial)| hint("declared input globs", path, partial, rules))
        .chain(
            workspace
                .iter()
                .filter(|(path, _)| !shown.contains_key(*path) && visible(Path::new(path)))
                .map(|(path, &partial)| hint("linked workspace inputs", path, partial, rules)),
        )
        .chain(incomplete.then(|| "some linked workspace inputs could not be listed".into()))
        .collect())
}

type Hints = BTreeMap<String, bool>;

fn hint(scope: &str, path: &str, partial: bool, rules: &FastIgnore) -> String {
    if partial {
        // Excluding this whole folder could cancel an intentional exception below it.
        return format!("{scope} skip the remaining Git-ignored entries under {path:?}");
    }
    let mut text = format!("{scope} skip Git-ignored {path:?}");
    if let Some(hint) = rules.hint(Path::new(path.trim_end_matches('/'))) {
        text.push_str(". ");
        text.push_str(&hint);
    }
    text
}

fn list_workspace(ignored: &GitIgnored<'_>, roots: &BTreeSet<PathBuf>, shown: &mut Hints) {
    for (path, &directory) in ignored.entries.iter() {
        if showable(ignored, path, directory)
            && roots
                .iter()
                .any(|root| path.starts_with(root) || directory && root.starts_with(path))
        {
            record(ignored, path, directory, false, shown);
        }
    }
}

fn list(
    loaded: &Loaded,
    ignored: &GitIgnored<'_>,
    unit: &str,
    shown: &mut Hints,
) -> Result<(), Unkeyable> {
    let model = loaded.compiled.model();
    let reads = GlobScope::new(&model.targets[unit].inputs().cloned().collect::<Vec<_>>())?;
    let rules = explicit::owner_rules(model, unit)
        .map(|(_, rule)| OwnerScope::new(rule))
        .collect::<Result<Vec<_>, _>>()?;
    for (path, &directory) in ignored.entries.iter() {
        if !showable(ignored, path, directory) {
            continue;
        }
        let text = path.to_str().expect("Git paths were decoded as UTF-8");
        if !reads.matches(path)
            && rules
                .iter()
                .any(|rule| rule.matches(path, text, directory, loaded))
        {
            record(ignored, path, directory, reads.can_contain(path), shown);
        }
    }
    Ok(())
}

fn record(
    ignored: &GitIgnored<'_>,
    path: &Path,
    directory: bool,
    reads_below: bool,
    shown: &mut Hints,
) {
    let partial = directory && (reads_below || ignored.rules.may_keep_below(path));
    *shown.entry(display_path(path, directory)).or_default() |= partial;
}

fn showable(ignored: &GitIgnored<'_>, path: &Path, directory: bool) -> bool {
    !fastgate_base::forbidden(path)
        && !path.ancestors().any(is_store)
        && !ignored.rules.skips(path, directory)
        && ignored.skips_boundary(path, directory)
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
