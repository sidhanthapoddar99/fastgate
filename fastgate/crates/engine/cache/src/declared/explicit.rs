//! Enumerate declared globs and literal inputs before fingerprinting.

use super::{
    Listing, Request,
    boundary::{children, verify_repo_prefix},
    covered_units,
    excludes::{Exclusions, NamedDirs, enabled_for, verify_workspace_file},
    refusal,
};
use crate::Unkeyable;
use crate::globs::{GlobScope, start as glob_start};
use crate::probe;
use fastgate_base::forbidden;
use fastgate_workspace::select::{Compiled, Pattern, RuleAction, reach::reach};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    time::Instant,
};

const MAX_VISITS: usize = 100_000;

/// Match explicit inputs even after a checkout stops being the current project.
/// A cleanup must verify the same inputs without loading another project's config.
pub fn explicit_inputs(
    root: &Path,
    patterns: &[Pattern],
    until: Instant,
    private: Option<&Path>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let project = fastgate_workspace::config::project::ProjectFile::default();
    let exclusions = Exclusions::explicit(&project, root, until);
    let excluded = private.as_slice();
    Walk::new(root, until, exclusions).paths(with_folders(root, patterns).iter(), excluded, false)
}

/// The declared and owned paths of the request's units. `listing` lists Git's ignored entries and
/// maps the checkout's files through the selection model once for every walk of its moment.
pub(super) fn paths<'a>(
    request: &Request<'a>,
    until: Instant,
    listing: &'a Listing<'_>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let (root, repo, git) = (listing.root(), &listing.place.repo, listing.inventory());
    let units = covered_units(request.compiled, &request.targets);
    let entries = units
        .iter()
        .any(|unit| enabled_for(request.project, unit))
        .then(|| listing.ignored())
        .transpose()?;
    let (mut reads, mut owned) = (Paths::new(), Paths::new());
    for unit in &units {
        let exclusions = Exclusions::new(request, root, repo, git, until, entries.clone(), unit)?;
        let (unit_reads, unit_owned) =
            Walk::new(root, until, exclusions).declared(request.compiled, unit)?;
        reads.extend(unit_reads);
        owned.extend(unit_owned);
    }
    for target in &request.targets {
        let exclusions = Exclusions::new(request, root, repo, git, until, entries.clone(), target)?;
        let patterns = with_folders(root, request.around.reads);
        reads.extend(Walk::new(root, until, exclusions).paths(patterns.iter(), &[], false)?);
    }
    let mut found = listing.mapped(request.compiled, &units, owned, git)?;
    // The inventory can supply an owned path even when the walk pruned its parent.
    let rules = &request.project.fastignore;
    if !rules.is_empty() {
        found.retain(|path| !rules.skips(path, false));
    }
    found.extend(reads);
    without_made(&mut found, request.around.made, git)?;
    Ok(found)
}

/// `patterns`, with each one that names a folder read as every file below it.
pub(super) fn with_folders(root: &Path, patterns: &[Pattern]) -> Vec<Pattern> {
    let whole = |pattern: &Pattern| {
        let mut pattern = pattern.clone();
        if root.join(&pattern.glob).is_dir() {
            pattern.glob = format!("{}/**", pattern.glob.trim_end_matches('/'));
        }
        pattern
    };
    patterns.iter().map(whole).collect()
}

/// Takes out of `found` the files that `made` names, itself or by a folder above, and that `git`,
/// the checkout's files, does not: a step writes them, so its own inputs stand for them.
fn without_made(found: &mut Paths, made: &[Pattern], git: &[String]) -> Result<(), Unkeyable> {
    if made.is_empty() {
        return Ok(());
    }
    let made = GlobScope::new(made)?;
    let git: BTreeSet<&str> = git.iter().map(String::as_str).collect();
    let listed = |path: &Path| path.to_str().is_none_or(|path| git.contains(path));
    found.retain(|path| listed(path) || !made.includes(path));
    Ok(())
}

/// The paths outside every dependency store that the stores the unit's walk meets lead to.
pub(super) fn linked_roots<'a>(
    compiled: &'a Compiled,
    unit: &str,
    root: &'a Path,
    until: Instant,
    exclusions: Exclusions<'a>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut walker = Walk::new(root, until, exclusions);
    walker.declared(compiled, unit)?;
    let mut roots = BTreeSet::new();
    while let Some(target) = walker.exclusions.next_source() {
        if roots.insert(target.clone()) {
            walker.workspace(&target)?;
        }
    }
    Ok(roots)
}

pub(super) fn owner_rules<'a>(
    model: &'a fastgate_workspace::select::Model,
    unit: &'a str,
) -> impl Iterator<Item = (usize, &'a fastgate_workspace::select::Rule)> {
    model.rules.iter().enumerate().filter(|(_, rule)| {
        let RuleAction::Owner(owner) = &rule.action else {
            return false;
        };
        let reach = reach(model, owner);
        reach.followed.contains_key(unit) || reach.direct.contains_key(unit)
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

    fn declared(&mut self, compiled: &Compiled, unit: &str) -> Result<(Paths, Paths), Unkeyable> {
        let model = compiled.model();
        let reads = self.paths(model.targets[unit].inputs(), &[], false)?;
        let mut owned = BTreeSet::new();
        let mut applicable = BTreeSet::new();
        for (index, rule) in owner_rules(model, unit) {
            applicable.insert(index);
            let excluded = excluded_trees(&rule.except);
            owned.extend(self.paths(rule.paths.iter(), &excluded, true)?);
        }
        owned.retain(|path| {
            path.to_str()
                .and_then(|text| compiled.rules().first(text))
                .is_some_and(|hit| applicable.contains(&hit.rule))
        });
        Ok((reads, owned))
    }

    fn workspace(&mut self, target: &Path) -> Result<(), Unkeyable> {
        self.check_budget()?;
        verify_relative(target)?;
        let scan = Scan {
            matcher: None,
            except: &[],
            named: Some(NamedDirs::None),
        };
        if self.exclusions.skip_git(target, true)?
            || self.exclusions.excluded(target, true, &NamedDirs::None)
        {
            return Ok(());
        }
        let path = self.root.join(target);
        let kind = path
            .symlink_metadata()
            .map_err(|_| refusal("the linked workspace destination could not be read"))?
            .file_type();
        if kind.is_dir() {
            self.scan(path, &scan, &mut Paths::new())?;
        } else if !kind.is_file() {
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
            if crate::globs::pattern(&input.glob) {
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
        let relative = start
            .strip_prefix(self.root)
            .map_err(|_| refusal("a declared input is outside the project"))?;
        if pruned(relative, scan.except) {
            return Ok(());
        }
        verify_relative(relative)?;
        self.exclusions.verify_store_prefix(relative)?;
        if self.skip_directory(relative, scan)? {
            return Ok(());
        }
        verify_repo_prefix(self.root, relative)?;
        self.exclusions.discover_stores(relative, scan.except)?;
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
            let Some(children) = children(self.root, &dir)? else {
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
        if child.file_name() == ".git" || pruned(relative, scan.except) {
            return Ok(());
        }
        if forbidden(relative) {
            if scan.matcher.is_none() && !self.exclusions.skips_private(relative) {
                return Err(refusal(
                    "a linked workspace contains an unkeyed private entry",
                ));
            }
            return Ok(());
        }
        if relative.to_str().is_none() {
            return Err(refusal("an input glob encountered a non-UTF-8 path"));
        }
        let may_contain_input = scan.can_contain(relative);
        let legacy = scan.named.is_some() && self.exclusions.legacy_owner_walk();
        if !legacy && !may_contain_input && !scan.matches(relative) {
            return Ok(());
        }
        let kind = child
            .file_type()
            .map_err(|_| refusal("an input glob's file type could not be read"))?;
        if kind.is_dir() {
            if may_contain_input || legacy {
                directories.push(path);
            }
            return Ok(());
        }
        if let Some(named) = &scan.named
            && (self.exclusions.skip_git(relative, false)?
                || self.exclusions.excluded(relative, false, named))
        {
            return Ok(());
        }
        if kind.is_symlink() {
            let linked_dir = path.metadata().is_ok_and(|meta| meta.is_dir());
            if let Some(named) = &scan.named
                && (linked_dir || self.exclusions.is_dependency_store(relative))
                && self.exclusions.skip(relative, named)?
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
        let Some(named) = &scan.named else {
            // Explicit reads and rewrites count even where the owner walk would prune.
            return Ok(false);
        };
        Ok(self.exclusions.skip_git(relative, true)?
            || self.exclusions.excluded(relative, true, named)
            || self.exclusions.skip(relative, named)?)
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
