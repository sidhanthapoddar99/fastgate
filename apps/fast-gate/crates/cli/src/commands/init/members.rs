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
        if !search.excludes(Path::new(&pattern.glob)) && !found.contains(Path::new(&pattern.glob)) {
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
    let trimmed = pattern.trim_start_matches("./");
    if trimmed.is_empty() && !pattern.is_empty() {
        "."
    } else {
        trimmed.trim_end_matches('/')
    }
}

fn literal(pattern: &str) -> bool {
    !pattern.contains(['*', '?', '[', '{', '\\'])
}

fn compile(patterns: &[Pattern]) -> Result<PatternSet, Failure> {
    let mut faults = Vec::new();
    PatternSet::new(patterns, "workspace members", &mut faults).ok_or(Failure(faults))
}

struct Prefixes {
    fixed: Vec<PatternSet>,
    recursive: Option<PatternSet>,
}

fn prefixes(patterns: &[Pattern]) -> Result<Prefixes, Failure> {
    let mut by_depth = Vec::<Vec<Pattern>>::new();
    let mut recursive = Vec::new();
    for pattern in patterns {
        let anchor = recursive_anchor(&pattern.glob);
        let fixed = anchor.unwrap_or(&pattern.glob);
        for (depth, (end, _)) in fixed.match_indices('/').enumerate() {
            if by_depth.len() == depth {
                by_depth.push(Vec::new());
            }
            by_depth[depth].push(prefix(pattern, fixed[..end].to_owned()));
        }
        if let Some(anchor) = anchor {
            if !anchor.is_empty() {
                recursive.push(prefix(pattern, anchor.to_owned()));
            }
            let subtree = if anchor.is_empty() {
                "**".into()
            } else {
                format!("{anchor}/**")
            };
            recursive.push(prefix(pattern, subtree));
        }
    }
    let fixed = by_depth
        .iter()
        .map(|paths| compile(paths))
        .collect::<Result<_, _>>()?;
    let recursive = (!recursive.is_empty())
        .then(|| compile(&recursive))
        .transpose()?;
    Ok(Prefixes { fixed, recursive })
}

fn prefix(original: &Pattern, glob: String) -> Pattern {
    Pattern {
        glob,
        source: original.source.clone(),
    }
}

/// Open-ended traversal starts at a recursive component or a brace expression that may span folders.
fn recursive_anchor(glob: &str) -> Option<&str> {
    let mut start = 0;
    for part in glob.split('/') {
        if part == "**" || part.rfind('{') > part.rfind('}') && glob[start..].contains('/') {
            return Some(glob[..start].trim_end_matches('/'));
        }
        start += part.len() + 1;
    }
    None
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
            self.visit(dir, depth, entry.map_err(fault)?, pending, found)?;
        }
        Ok(())
    }

    fn visit(
        &self,
        dir: &Path,
        depth: usize,
        entry: std::fs::DirEntry,
        pending: &mut Vec<(PathBuf, usize)>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Failure> {
        let name = entry.file_name();
        let kind = entry
            .file_type()
            .map_err(|e| unreadable(&entry.path(), e))?;
        if self.skip_recursive_folder(&name) || !(kind.is_dir() || kind.is_symlink()) {
            return Ok(());
        }
        let relative = dir.join(name);
        let Some(path) = relative.to_str() else {
            return Ok(());
        };
        if self.excluded.is_match(path) {
            return Ok(());
        }
        let member = self.included.is_match(path);
        let descend = self.descend(path, depth);
        if kind.is_symlink() {
            // Workspace discovery stays inside the checkout and never follows aliases.
            if member || descend {
                return Err(unreadable(
                    &entry.path(),
                    "workspace path traverses a symbolic link",
                ));
            }
            return Ok(());
        }
        if member {
            found.insert(relative.clone());
        }
        if descend {
            pending.push((relative, depth + 1));
        }
        Ok(())
    }

    fn excludes(&self, path: &Path) -> bool {
        path.ancestors()
            .filter_map(Path::to_str)
            .any(|path| self.excluded.is_match(path))
    }

    fn descend(&self, path: &str, depth: usize) -> bool {
        self.prefixes
            .fixed
            .get(depth)
            .is_some_and(|set| set.is_match(path))
            || self
                .prefixes
                .recursive
                .as_ref()
                .is_some_and(|set| set.is_match(path))
    }

    fn skip_recursive_folder(&self, name: &std::ffi::OsStr) -> bool {
        self.prefixes.recursive.is_some()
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
