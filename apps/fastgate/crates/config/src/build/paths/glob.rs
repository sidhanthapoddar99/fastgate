//! Check the links a filesystem glob could use below its fixed prefix.

use super::Paths;
use globset::{GlobBuilder, GlobMatcher};
use std::io;
use std::path::{Path, PathBuf};

impl Paths<'_> {
    pub(super) fn check_glob_links(&self, base: &Path, suffix: &str) -> Result<(), String> {
        if base == Path::new("/") {
            return Err("a file glob needs a fixed folder below /".into());
        }
        let parts: Vec<_> = suffix.split('/').collect();
        let recursive = parts.contains(&"**");
        let matcher = compile(suffix)?;
        // A prefix inside an alternation can be incomplete. In that case keep searching its
        // directories. The whole pattern still determines which leaves match.
        let prefixes: Vec<_> = (1..parts.len())
            .map(|depth| compile(&parts[..depth].join("/")).ok())
            .collect();
        let search = Search {
            base,
            matcher,
            prefixes,
            recursive,
        };
        search.walk(self, base, 0, &mut vec![base.to_path_buf()])
    }
}

struct Search<'a> {
    base: &'a Path,
    matcher: GlobMatcher,
    prefixes: Vec<Option<GlobMatcher>>,
    recursive: bool,
}

impl Search<'_> {
    fn walk(
        &self,
        paths: &Paths<'_>,
        dir: &Path,
        depth: usize,
        ancestors: &mut Vec<PathBuf>,
    ) -> Result<(), String> {
        let read_error = |err: io::Error| format!("{} could not be read: {err}", dir.display());
        let entries = match std::fs::read_dir(dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result.map_err(read_error)?,
        };
        for entry in entries {
            let entry = entry.map_err(read_error)?;
            let path = entry.path();
            let rel = path.strip_prefix(self.base).expect("entry below glob base");
            let kind = entry.file_type().map_err(read_error)?;
            let stem = self.recursive
                || self.prefixes.get(depth).is_some_and(|matcher| {
                    matcher.as_ref().is_none_or(|matcher| matcher.is_match(rel))
                });
            let link = kind.is_symlink() && (stem || self.matcher.is_match(rel));
            let real = if link {
                paths
                    .checked_path(&path)
                    .map_err(|why| format!("{}: {why}", path.display()))?
            } else {
                ancestors.last().expect("a parent").join(entry.file_name())
            };
            if stem && (kind.is_dir() || link && real.is_dir()) {
                if ancestors.contains(&real) {
                    return Err(format!("{} leads to a directory cycle", path.display()));
                }
                ancestors.push(real);
                self.walk(paths, &path, depth + 1, ancestors)?;
                ancestors.pop();
            }
        }
        Ok(())
    }
}

fn compile(pattern: &str) -> Result<GlobMatcher, String> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| format!("invalid file glob `{pattern}`: {}", error.kind()))
}
