//! Discover the inputs checked before and after a native command.

use super::{WatchPaths, invoke, normalized};
use crate::inputs;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::Path;

/// One observation of the checkout. The TypeScript source walk is shared by its units.
pub struct PublicationInputs<'a> {
    root: &'a Path,
    files: &'a [String],
    typescript: Option<BTreeSet<String>>,
}

impl<'a> PublicationInputs<'a> {
    pub fn new(root: &'a Path, files: &'a [String]) -> Self {
        Self {
            root,
            files,
            typescript: None,
        }
    }

    pub fn watch(&mut self, unit: &Unit) -> invoke::Result<BTreeSet<String>> {
        let root = self.root;
        let unit = normalized(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
        let paths = inputs::paths(&unit, root, self.files)
            .map_err(|why| invoke::unreadable(&unit, &why))?;
        let watch = if unit.tool == Tool::Tsc {
            let candidates = self.typescript(&unit)?.clone();
            WatchPaths::with_candidates(&unit, root, &paths, self.files, candidates)?
        } else {
            WatchPaths::of(&unit, root, &paths, self.files)?
        };
        Ok(watch.names)
    }

    fn typescript(&mut self, unit: &Unit) -> invoke::Result<&BTreeSet<String>> {
        if self.typescript.is_none() {
            self.typescript = Some(
                inputs::baseline::typescript_candidates(self.root)
                    .map_err(|why| invoke::unreadable(unit, &why))?,
            );
        }
        Ok(self
            .typescript
            .as_ref()
            .expect("the candidate walk succeeded"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_units_share_discovery_only_within_one_observation() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        for folder in ["a", "b"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("source.ts"), "export {}\n").unwrap();
        }
        let mut before = PublicationInputs::new(root, &[]);
        let watched = before.watch(&typescript("a")).unwrap();
        assert!(watched.contains("a/source.ts"));
        assert!(watched.contains("b/source.ts"));

        std::fs::write(root.join("b/extra.ts"), "export {}\n").unwrap();
        let stable = before.watch(&typescript("b")).unwrap();
        assert!(stable.contains("b/source.ts"));
        assert!(!stable.contains("b/extra.ts"));

        let mut after = PublicationInputs::new(root, &[]);
        let updated = after.watch(&typescript("b")).unwrap();
        assert!(updated.contains("b/extra.ts"));
    }

    fn typescript(root: &str) -> Unit {
        Unit {
            name: root.into(),
            tool: Tool::Tsc,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: "7.0.2".into(),
            project_file: None,
            args: Vec::new(),
        }
    }
}
