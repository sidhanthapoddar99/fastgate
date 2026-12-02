//! Enumerate explicitly declared inputs even when Git ignores them.

use super::{Request, refusal};
use crate::Unkeyable;
use fast_gate_observe::{forbidden, probe};
use fast_gate_select::{Pattern, matcher::PatternSet, model::RuleOrigin};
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
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut found = BTreeSet::new();
    let mut visits = 0;
    for input in patterns(request) {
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
            scan(root, start, &matcher, &mut found, &mut visits, until)?;
        } else {
            let path = PathBuf::from(&input.glob);
            verify_relative(&path)?;
            found.insert(path);
        }
    }
    Ok(found)
}

fn patterns<'a>(request: &'a Request<'_>) -> impl Iterator<Item = &'a Pattern> {
    let model = request.compiled.model();
    model
        .targets
        .iter()
        .filter(|(target, _)| request.targets.contains(target.as_str()))
        .flat_map(|(_, target)| &target.reads)
        .chain(
            model
                .rules
                .iter()
                .filter_map(|rule| match &rule.origin {
                    RuleOrigin::Owns { target } if request.targets.contains(target.as_str()) => {
                        Some(&rule.paths)
                    }
                    _ => None,
                })
                .flatten(),
        )
}

fn scan(
    root: &Path,
    start: PathBuf,
    matcher: &PatternSet,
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
            if child.file_name() == ".git" || forbidden(relative) {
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
