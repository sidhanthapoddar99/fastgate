//! Enumerate explicitly declared inputs even when Git ignores them.

use super::{
    Request,
    excludes::{Exclusions, NamedDirs},
    refusal,
};
use crate::Unkeyable;
use fastgate_git::Repo;
use fastgate_observe::{forbidden, probe};
use fastgate_select::{Pattern, RuleAction, matcher::PatternSet, reach::reach};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    time::Instant,
};

const MAX_VISITS: usize = 100_000;

pub(super) fn paths<'a>(
    request: &Request<'a>,
    root: &'a Path,
    until: Instant,
    repo: &'a Repo,
    git: &'a [String],
) -> Result<(BTreeSet<PathBuf>, BTreeSet<PathBuf>), Unkeyable> {
    let model = request.compiled.model();
    let units = covered_units(request);
    let reads = units.iter().flat_map(|name| &model.targets[*name].reads);
    let mut walker = Walk {
        root,
        until,
        visits: 0,
        exclusions: Exclusions::new(request, root, repo, git, until),
    };
    let reads = walker.paths(reads, &[], false)?;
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
        owned.extend(walker.paths(rule.paths.iter(), &excluded, true)?);
    }
    // An excluded path can be unowned. It is still a declared input if a target reads it.
    let owned = owned.into_iter().filter(|path| {
        path.to_str()
            .and_then(|path| request.compiled.rules().first(path))
            .is_some_and(|hit| matches!(model.rules[hit.rule].action, RuleAction::Owner(_)))
    });
    let mut found = crate::inventory::map_paths(request.compiled, &units, owned, git.to_vec())?;
    let (lockfiles, stores) = walker.exclusions.into_inputs();
    found.extend(reads);
    found.extend(lockfiles);
    Ok((found, stores))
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

struct Walk<'a> {
    root: &'a Path,
    until: Instant,
    visits: usize,
    exclusions: Exclusions<'a>,
}

struct Scan<'a> {
    matcher: PatternSet,
    except: &'a [&'a Path],
    named: Option<NamedDirs>,
}

impl<'a> Walk<'a> {
    fn paths(
        &mut self,
        patterns: impl Iterator<Item = &'a Pattern>,
        except: &[&Path],
        owner: bool,
    ) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        let mut found = BTreeSet::new();
        for input in patterns {
            if let Some(index) = input.glob.find(['*', '?', '[', '{']) {
                let prefix = input.glob[..index]
                    .rsplit_once('/')
                    .map_or("", |(prefix, _)| prefix);
                let matcher = PatternSet::new(
                    std::slice::from_ref(input),
                    "declared input",
                    &mut Vec::new(),
                )
                .ok_or_else(|| refusal("a declared input glob could not be compiled"))?;
                let named = owner.then(|| self.exclusions.named(input));
                let scan = Scan {
                    matcher,
                    except,
                    named,
                };
                self.scan(self.root.join(prefix), &scan, &mut found)?;
            } else {
                let path = PathBuf::from(&input.glob);
                verify_relative(&path)?;
                if !pruned(&path, except) {
                    found.insert(path);
                }
            }
        }
        Ok(found)
    }

    fn scan(
        &mut self,
        start: PathBuf,
        scan: &Scan<'_>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let mut directories = vec![start];
        while let Some(dir) = directories.pop() {
            self.check_budget()?;
            let relative = dir
                .strip_prefix(self.root)
                .map_err(|_| refusal("a declared input is outside the project"))?;
            if pruned(relative, scan.except) {
                continue;
            }
            verify_relative(relative)?;
            if self.skip_default(relative, scan)? {
                continue;
            }
            let Some(children) = children(&dir)? else {
                continue;
            };
            for child in children {
                self.check_budget()?;
                let child = child
                    .map_err(|_| refusal("an input glob's directory entry could not be read"))?;
                self.visit(child, scan, &mut directories, found)?;
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        child: fs::DirEntry,
        scan: &Scan<'_>,
        directories: &mut Vec<PathBuf>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let path = child.path();
        let relative = path
            .strip_prefix(self.root)
            .expect("a checked directory child");
        if child.file_name() == ".git" || forbidden(relative) || pruned(relative, scan.except) {
            return Ok(());
        }
        let kind = child
            .file_type()
            .map_err(|_| refusal("an input glob's file type could not be read"))?;
        if kind.is_dir() {
            directories.push(path);
            return Ok(());
        }
        if kind.is_symlink() && path.metadata().is_ok_and(|meta| meta.is_dir()) {
            if self.skip_default(relative, scan)? {
                return Ok(());
            }
            return Err(refusal("an input glob traverses a linked directory"));
        }
        let text = relative
            .to_str()
            .ok_or_else(|| refusal("an input glob encountered a non-UTF-8 path"))?;
        if scan.matcher.is_match(text) {
            found.insert(relative.to_owned());
        }
        Ok(())
    }

    fn skip_default(&mut self, relative: &Path, scan: &Scan<'_>) -> Result<bool, Unkeyable> {
        match &scan.named {
            Some(named) => self.exclusions.skip(relative, named),
            None => Ok(false),
        }
    }

    fn check_budget(&mut self) -> Result<(), Unkeyable> {
        self.visits += 1;
        if self.visits > MAX_VISITS || probe::remaining(self.until).is_err() {
            return Err(refusal(
                "the declared input glob inventory exceeded its limit",
            ));
        }
        Ok(())
    }
}

fn children(dir: &Path) -> Result<Option<fs::ReadDir>, Unkeyable> {
    match dir.canonicalize() {
        Ok(path) if path == dir => {}
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => {
            return Err(refusal(
                "an input glob traverses an unresolved or linked directory",
            ));
        }
    }
    match fs::read_dir(dir) {
        Ok(children) => Ok(Some(children)),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(refusal("an input glob's directory could not be listed")),
    }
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
