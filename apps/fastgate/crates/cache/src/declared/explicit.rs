//! Enumerate declared globs and literal inputs before fingerprinting.

use super::{
    Request, SelectionMemo, covered_units,
    excludes::{Exclusions, GlobScope, NamedDirs, PrunedInputs, glob_start, verify_workspace_file},
    refusal,
};
use crate::Unkeyable;
use fastgate_git::Repo;
use fastgate_observe::{forbidden, probe};
use fastgate_select::{Compiled, Pattern, RuleAction, reach::reach};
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
    memo: Option<&SelectionMemo>,
) -> Result<(BTreeSet<PathBuf>, PrunedInputs), Unkeyable> {
    let units = covered_units(request.compiled, &request.targets);
    let exclusions = Exclusions::new(request, root, repo, git, until, &units)?;
    let mut walker = Walk::new(root, until, exclusions);
    let (reads, owned) = walker.declared(request.compiled, &units)?;
    // An excluded path can be unowned. It is still a declared input if a target reads it.
    let owned = owned.into_iter().filter(|path| {
        path.to_str()
            .and_then(|path| request.compiled.rules().first(path))
            .is_some_and(|hit| {
                matches!(
                    request.compiled.model().rules[hit.rule].action,
                    RuleAction::Owner(_)
                )
            })
    });
    let mut found =
        crate::inventory::map_paths(request.compiled, &units, owned, git.to_vec(), memo)?;
    found.extend(reads);
    walker.linked(&mut found)?;
    let (lockfiles, stores) = walker.exclusions.into_inputs();
    found.extend(lockfiles);
    Ok((found, stores))
}

pub(super) fn linked_roots<'a>(
    compiled: &'a Compiled,
    units: &BTreeSet<&str>,
    root: &'a Path,
    until: Instant,
    exclusions: Exclusions<'a>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut walker = Walk::new(root, until, exclusions);
    walker.declared(compiled, units)?;
    walker.linked(&mut BTreeSet::new())
}

pub(super) fn owner_rules<'a>(
    model: &'a fastgate_select::Model,
    units: &'a BTreeSet<&str>,
) -> impl Iterator<Item = &'a fastgate_select::Rule> {
    model.rules.iter().filter(|rule| {
        let RuleAction::Owner(owner) = &rule.action else {
            return false;
        };
        let reach = reach(model, owner);
        units
            .iter()
            .any(|name| reach.followed.contains_key(*name) || reach.direct.contains_key(*name))
    })
}

// A literal entry and its recursive glob together cover the whole tree, including a link at
// its root. Leave all other glob relationships to the ownership matcher.
pub(super) fn excluded_trees(except: &[Pattern]) -> Vec<&Path> {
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
    matcher: Option<&'a GlobScope>,
    except: &'a [&'a Path],
    named: Option<NamedDirs>,
}

impl Scan<'_> {
    fn can_contain(&self, directory: &Path) -> bool {
        self.matcher
            .is_none_or(|matcher| matcher.can_contain(directory))
    }

    fn matches(&self, path: &Path) -> bool {
        self.matcher.is_none_or(|matcher| matcher.matches(path))
    }
}

type Paths = BTreeSet<PathBuf>;

impl<'a> Walk<'a> {
    fn new(root: &'a Path, until: Instant, exclusions: Exclusions<'a>) -> Self {
        Self {
            root,
            until,
            visits: 0,
            exclusions,
        }
    }

    fn declared(
        &mut self,
        compiled: &Compiled,
        units: &BTreeSet<&str>,
    ) -> Result<(Paths, Paths), Unkeyable> {
        let model = compiled.model();
        let reads = units.iter().flat_map(|name| &model.targets[*name].reads);
        let reads = self.paths(reads, &[], false)?;
        let mut owned = BTreeSet::new();
        for rule in owner_rules(model, units) {
            let excluded = excluded_trees(&rule.except);
            owned.extend(self.paths(rule.paths.iter(), &excluded, true)?);
        }
        Ok((reads, owned))
    }

    fn linked(&mut self, found: &mut Paths) -> Result<Paths, Unkeyable> {
        let mut roots = BTreeSet::new();
        while let Some((link, target)) = self.exclusions.next_link() {
            if roots.insert(target.clone()) {
                self.workspace(&target, found).map_err(|why| refusal(&format!(
                    "dependency link {link:?} points to {target:?}, which could not be keyed. {}",
                    why.0
                )))?;
            }
        }
        Ok(roots)
    }

    fn workspace(&mut self, target: &Path, found: &mut Paths) -> Result<(), Unkeyable> {
        self.check_budget()?;
        verify_relative(target)?;
        let scan = Scan {
            matcher: None,
            except: &[],
            named: Some(NamedDirs::None),
        };
        if self.exclusions.skip_git(target, true)?
            || target
                .parent()
                .is_some_and(|parent| self.exclusions.excludes_directory(parent))
        {
            return Ok(());
        }
        let path = self.root.join(target);
        let kind = path
            .symlink_metadata()
            .map_err(|_| refusal("the linked workspace destination could not be read"))?
            .file_type();
        if kind.is_dir() {
            self.scan(path, &scan, found)?;
        } else if kind.is_file() {
            if !self.exclusions.skip_git(target, false)? {
                found.insert(target.to_owned());
            }
        } else {
            return Err(refusal(
                "the linked workspace destination changed or is unsupported",
            ));
        }
        Ok(())
    }

    fn paths<'pattern>(
        &mut self,
        patterns: impl Iterator<Item = &'pattern Pattern>,
        except: &[&Path],
        owner: bool,
    ) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        let mut found = BTreeSet::new();
        for input in patterns {
            if input.glob.contains(['*', '?', '[', '{', '\\']) {
                let prefix = glob_start(&input.glob);
                let matcher = GlobScope::new(std::slice::from_ref(input))?;
                let named = owner.then(|| self.exclusions.named(input));
                let scan = Scan {
                    matcher: Some(&matcher),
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
            if self.skip_directory(relative, scan)? {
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
        if relative.to_str().is_none() {
            return Err(refusal("an input glob encountered a non-UTF-8 path"));
        }
        let may_contain_input = scan.can_contain(relative);
        if !may_contain_input && !scan.matches(relative) {
            return Ok(());
        }
        if self.exclusions.skip_git(relative, may_contain_input)? {
            return Ok(());
        }
        let kind = child
            .file_type()
            .map_err(|_| refusal("an input glob's file type could not be read"))?;
        if kind.is_dir() {
            if may_contain_input {
                directories.push(path);
            }
            return Ok(());
        }
        if self.exclusions.skip_git(relative, false)? {
            return Ok(());
        }
        if kind.is_symlink() {
            let linked_dir = path.metadata().is_ok_and(|meta| meta.is_dir());
            if (linked_dir || self.exclusions.is_dependency_store(relative))
                && self.skip_default(relative, scan)?
            {
                return Ok(());
            }
            if linked_dir {
                return Err(refusal("an input glob traverses a linked directory"));
            }
            if scan.matcher.is_none() {
                verify_workspace_file(self.root, relative)?;
            }
        }
        if scan.matches(relative) {
            found.insert(relative.to_owned());
        }
        Ok(())
    }

    fn skip_directory(&mut self, relative: &Path, scan: &Scan<'_>) -> Result<bool, Unkeyable> {
        Ok(self.exclusions.skip_git(relative, true)?
            || self.exclusions.excludes_directory(relative)
            || self.skip_default(relative, scan)?)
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
