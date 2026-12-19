//! Match the sorted inventory once, in the target's source directory.
use crate::config::keys::target::TestFiles;
use std::path::{Path, PathBuf};

impl TestFiles {
    pub(super) fn matcher(&self) -> Result<globset::GlobSet, String> {
        if let Some(root) = self.root.as_deref()
            && root != "."
            && !fastgate_base::path::checkout_label(root)
        {
            return Err("test-files.root must name a folder inside the project".into());
        }
        if !self.patterns.iter().any(|p| !p.starts_with('!')) {
            return Err("test-files needs at least one inclusion pattern".into());
        }
        let globs = self
            .patterns
            .iter()
            .map(|p| p.strip_prefix('!').unwrap_or(p).to_owned())
            .collect::<Vec<_>>();
        crate::config::build::values::file_matcher(&globs)
    }

    pub fn directory(&self, root: &Path, cwd: &Path) -> PathBuf {
        self.root
            .as_ref()
            .map_or_else(|| cwd.to_owned(), |p| root.join(p))
    }

    /// The same sorted, explicit file arguments for the pass and the test process.
    pub fn select(
        &self,
        root: &Path,
        cwd: &Path,
        inventory: &[String],
    ) -> Result<Vec<String>, String> {
        let directory = self.directory(root, cwd);
        let relative = directory
            .strip_prefix(root)
            .map_err(|_| "test-files must be inside the project")?;
        let folder =
            fastgate_base::path::slashes(relative).ok_or("test-files needs a UTF-8 folder")?;
        let prefix = if folder.is_empty() || folder == "." {
            String::new()
        } else {
            format!("{folder}/")
        };
        let matcher = self.matcher()?;
        let checkout = fastgate_base::fs::Beneath::open(root).map_err(|e| e.to_string())?;
        let mut selected = Vec::new();
        let mut matches = Vec::new();
        let start = inventory.partition_point(|path| path < &prefix);
        for path in inventory[start..]
            .iter()
            .take_while(|p| p.starts_with(&prefix))
        {
            let name = &path[prefix.len()..];
            matcher.matches_into(name, &mut matches);
            let Some(index) = matches.last() else {
                continue;
            };
            if self.patterns[*index].starts_with('!') {
                continue;
            }
            if fastgate_base::forbidden(Path::new(path))
                || !fastgate_base::path::checkout_label(path)
            {
                return Err(format!("cannot run `{path}` as a test"));
            }
            match checkout
                .regular(Path::new(path))
                .map_err(|e| format!("could not inspect {path}: {e}"))?
            {
                Some(true) => selected.push(format!("./{name}")),
                Some(false) => {
                    return Err(format!("test-files matched a nonregular file `{path}`"));
                }
                None => continue,
            }
        }
        if selected.is_empty() {
            return Err("test-files matched no test files".into());
        }
        Ok(selected)
    }
}
