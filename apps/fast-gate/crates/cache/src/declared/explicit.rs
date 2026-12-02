//! Enumerate explicitly declared inputs even when Git ignores them.

use super::{Request, refusal};
use crate::Unkeyable;
use fast_gate_observe::{forbidden, probe};
use fast_gate_select::{Pattern, RuleAction, matcher::PatternSet, reach::reach};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    time::Instant,
};

const MAX_VISITS: usize = 100_000;

pub(super) fn paths(
    request: &Request<'_>,
    root: &Path,
    until: Instant,
    git: Vec<String>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let model = request.compiled.model();
    let units = covered_units(request);
    let reads = units.iter().flat_map(|name| &model.targets[*name].reads);
    let mut visits = 0;
    let reads = walk(reads, root, &[], &mut visits, until)?;
    let owners = model.rules.iter().filter(|rule| {
        let RuleAction::Owner(owner) = &rule.action else {
            return false;
        };
        let reach = reach(model, owner);
        units
            .iter()
            .any(|name| reach.followed.contains_key(*name) || reach.direct.contains_key(*name))
    });
    let mut owned = BTreeSet::new();
    for rule in owners {
        let excluded = excluded_trees(&rule.except);
        owned.extend(walk(
            rule.paths.iter(),
            root,
            &excluded,
            &mut visits,
            until,
        )?);
    }
    // An excluded path can be unowned. It is still a declared input if a target reads it.
    let owned = owned.into_iter().filter(|path| {
        path.to_str()
            .and_then(|path| request.compiled.rules().first(path))
            .is_some_and(|hit| matches!(model.rules[hit.rule].action, RuleAction::Owner(_)))
    });
    let mut found = crate::inventory::map_paths(request.compiled, &units, owned, git)?;
    found.extend(reads);
    Ok(found)
}

fn covered_units<'a>(request: &'a Request<'a>) -> BTreeSet<&'a str> {
    let mut units = request.targets.clone();
    loop {
        let covered: Vec<_> = request
            .compiled
            .model()
            .targets
            .iter()
            .filter(|(name, target)| {
                !units.contains(name.as_str())
                    && target
                        .covered_by
                        .iter()
                        .any(|by| units.contains(by.name.as_str()))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        if covered.is_empty() {
            return units;
        }
        units.extend(covered);
    }
}

// A literal entry and its recursive glob together cover the whole tree, including a link at
// its root. Leave all other glob relationships to the ownership matcher.
fn excluded_trees(except: &[Pattern]) -> Vec<&Path> {
    let patterns: BTreeSet<_> = except.iter().map(|pattern| pattern.glob.as_str()).collect();
    patterns
        .iter()
        .filter_map(|pattern| {
            let dir = pattern.strip_suffix("/**")?;
            let path = Path::new(dir);
            (patterns.contains(dir)
                && !dir.contains(['*', '?', '[', ']', '{', '}', '\\'])
                && dir.split('/').all(|component| !component.is_empty())
                && verify_relative(path).is_ok())
            .then_some(path)
        })
        .collect()
}

fn pruned(path: &Path, excluded: &[&Path]) -> bool {
    excluded.iter().any(|directory| path.starts_with(directory))
}

fn walk<'a>(
    patterns: impl Iterator<Item = &'a Pattern>,
    root: &Path,
    excluded: &[&Path],
    visits: &mut usize,
    until: Instant,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut found = BTreeSet::new();
    for input in patterns {
        if let Some(index) = input.glob.find(['*', '?', '[', '{']) {
            let prefix = input.glob[..index]
                .rsplit_once('/')
                .map_or("", |(prefix, _)| prefix);
            let start = root.join(prefix);
            let matcher = PatternSet::new(
                std::slice::from_ref(input),
                "declared input",
                &mut Vec::new(),
            )
            .ok_or_else(|| refusal("a declared input glob could not be compiled"))?;
            scan(root, start, &matcher, excluded, &mut found, visits, until)?;
        } else {
            let path = PathBuf::from(&input.glob);
            verify_relative(&path)?;
            if !pruned(&path, excluded) {
                found.insert(path);
            }
        }
    }
    Ok(found)
}

fn scan(
    root: &Path,
    start: PathBuf,
    matcher: &PatternSet,
    excluded: &[&Path],
    found: &mut BTreeSet<PathBuf>,
    visits: &mut usize,
    until: Instant,
) -> Result<(), Unkeyable> {
    let mut directories = vec![start];
    while let Some(dir) = directories.pop() {
        check_budget(visits, until)?;
        let relative = dir
            .strip_prefix(root)
            .map_err(|_| refusal("a declared input is outside the project"))?;
        if pruned(relative, excluded) {
            continue;
        }
        verify_relative(relative)?;
        match dir.canonicalize() {
            Ok(path) if path == dir => {}
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {
                return Err(refusal(
                    "an input glob traverses an unresolved or linked directory",
                ));
            }
        }
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(refusal("an input glob's directory could not be listed")),
        };
        for child in children {
            check_budget(visits, until)?;
            let child =
                child.map_err(|_| refusal("an input glob's directory entry could not be read"))?;
            let path = child.path();
            let relative = path.strip_prefix(root).expect("a checked directory child");
            if child.file_name() == ".git" || forbidden(relative) || pruned(relative, excluded) {
                continue;
            }
            let kind = child
                .file_type()
                .map_err(|_| refusal("an input glob's file type could not be read"))?;
            if kind.is_dir() {
                directories.push(path);
                continue;
            }
            let text = relative
                .to_str()
                .ok_or_else(|| refusal("an input glob encountered a non-UTF-8 path"))?;
            if kind.is_symlink() && path.metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(refusal("an input glob traverses a linked directory"));
            }
            if matcher.is_match(text) {
                found.insert(relative.to_owned());
            }
        }
    }
    Ok(())
}

fn check_budget(visits: &mut usize, until: Instant) -> Result<(), Unkeyable> {
    *visits += 1;
    if *visits > MAX_VISITS || probe::remaining(until).is_err() {
        return Err(refusal(
            "the declared input glob inventory exceeded its limit",
        ));
    }
    Ok(())
}

fn verify_relative(path: &Path) -> Result<(), Unkeyable> {
    if forbidden(path)
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
    {
        return Err(refusal(
            "a declared input names a private path or is outside the project",
        ));
    }
    Ok(())
}
