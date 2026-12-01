//! Walk only directories that could hold a declared workspace member.

use crate::frame::spec::Failure;
use fast_gate_diag::{Diagnostic, Location, codes::config as code};
use fast_gate_select::{Pattern, matcher::PatternSet};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn find(
    root: &Path,
    manifest: &Path,
    include: &[String],
    exclude: &[String],
) -> Result<BTreeSet<PathBuf>, Failure> {
    let include = patterns(manifest, include);
    let exclude = compile(&patterns(manifest, exclude))?;
    let search = Search {
        root,
        included: compile(&include)?,
        excluded: exclude,
        prefixes: prefixes(&include)?,
    };
    let found = search.find()?;
    for pattern in include.iter().filter(|r| literal(&r.glob)) {
        if !search.excluded.is_match(&pattern.glob) && !found.contains(Path::new(&pattern.glob)) {
            return Err(unreadable(
                &root.join(&pattern.glob),
                "declared workspace directory is missing",
            ));
        }
    }
    Ok(found)
}

fn patterns(manifest: &Path, globs: &[String]) -> Vec<Pattern> {
    globs
        .iter()
        .map(|glob| normalized(glob))
        .filter(|glob| *glob != ".")
        .map(|glob| Pattern {
            glob: glob.to_owned(),
            source: Location::file(manifest),
        })
        .collect()
}

pub(super) fn explicitly_listed(entries: &[String], dir: &Path) -> bool {
    dir.to_str()
        .is_some_and(|dir| entries.iter().any(|entry| normalized(entry) == dir))
}

fn normalized(pattern: &str) -> &str {
    pattern.trim_start_matches("./").trim_end_matches('/')
}

fn literal(pattern: &str) -> bool {
    !pattern.contains(['*', '?', '[', '{', '\\'])
}

fn compile(patterns: &[Pattern]) -> Result<PatternSet, Failure> {
    let mut faults = Vec::new();
    PatternSet::new(patterns, "workspace members", &mut faults).ok_or(Failure(faults))
}

/// A recursive component or an alternation with a slash needs open-ended descent.
enum Prefixes {
    Fixed(Vec<PatternSet>),
    Recursive,
}

fn prefixes(patterns: &[Pattern]) -> Result<Prefixes, Failure> {
    let mut by_depth = Vec::<Vec<Pattern>>::new();
    for pattern in patterns {
        let glob = &pattern.glob;
        if glob.split('/').any(|part| part == "**") || glob.contains('{') && glob.contains('/') {
            return Ok(Prefixes::Recursive);
        }
        for (depth, (end, _)) in glob.match_indices('/').enumerate() {
            if by_depth.len() == depth {
                by_depth.push(Vec::new());
            }
            by_depth[depth].push(Pattern {
                glob: glob[..end].to_owned(),
                source: pattern.source.clone(),
            });
        }
    }
    let sets = by_depth
        .iter()
        .map(|paths| compile(paths))
        .collect::<Result<_, _>>()?;
    Ok(Prefixes::Fixed(sets))
}

struct Search<'a> {
    root: &'a Path,
    included: PatternSet,
    excluded: PatternSet,
    prefixes: Prefixes,
}

impl Search<'_> {
    fn find(&self) -> Result<BTreeSet<PathBuf>, Failure> {
        let mut found = BTreeSet::new();
        let mut pending = vec![(PathBuf::new(), 0)];
        while let Some((dir, depth)) = pending.pop() {
            self.children(&dir, depth, &mut pending, &mut found)?;
        }
        Ok(found)
    }

    fn children(
        &self,
        dir: &Path,
        depth: usize,
        pending: &mut Vec<(PathBuf, usize)>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Failure> {
        let full = self.root.join(dir);
        let fault = |e: std::io::Error| unreadable(&full, e.to_string());
        for entry in std::fs::read_dir(&full).map_err(fault)? {
            let entry = entry.map_err(fault)?;
            let kind = entry.file_type().map_err(fault)?;
            if self.skip_recursive_folder(&entry.file_name())
                || !(kind.is_dir() || kind.is_symlink())
            {
                continue;
            }
            let relative = dir.join(entry.file_name());
            let Some(path) = relative.to_str() else {
                continue;
            };
            let member = self.included.is_match(path) && !self.excluded.is_match(path);
            let descend = self.descend(path, depth);
            if kind.is_symlink() {
                // Workspace discovery stays inside the checkout and never follows aliases.
                if member {
                    return Err(unreadable(
                        &entry.path(),
                        "workspace member is a symbolic link",
                    ));
                }
                continue;
            }
            if member {
                found.insert(relative.clone());
            }
            if descend {
                pending.push((relative, depth + 1));
            }
        }
        Ok(())
    }

    fn descend(&self, path: &str, depth: usize) -> bool {
        match &self.prefixes {
            Prefixes::Fixed(sets) => sets.get(depth).is_some_and(|set| set.is_match(path)),
            Prefixes::Recursive => true,
        }
    }

    fn skip_recursive_folder(&self, name: &std::ffi::OsStr) -> bool {
        matches!(self.prefixes, Prefixes::Recursive)
            && matches!(
                name.to_str(),
                Some(".git" | ".worktrees" | "node_modules" | "target" | ".venv")
            )
    }
}

pub(super) fn unreadable(path: &Path, why: impl std::fmt::Display) -> Failure {
    Diagnostic::error(&code::UNREADABLE, format!("{}: {why}", path.display()))
        .at(Location::file(path))
        .next("fast-gate init --help")
        .into()
}
