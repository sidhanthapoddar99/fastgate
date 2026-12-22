//! Discover the inputs checked before and after a native command.

use super::{WatchPaths, invoke, normalized};
use crate::inputs;
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::Path;

/// One observation of the checkout. A walk of the whole checkout is shared by the units whose
/// tool takes it for its candidates, and what it saw of each file by every unit.
pub struct PublicationInputs<'a> {
    root: &'a Path,
    files: &'a [String],
    project_walk: Option<BTreeSet<String>>,
    seen: inputs::Seen,
}

impl<'a> PublicationInputs<'a> {
    pub fn new(root: &'a Path, files: &'a [String]) -> Self {
        Self {
            root,
            files,
            project_walk: None,
            seen: inputs::Seen::default(),
        }
    }

    /// The names that `unit` rests on, and those among them that are its configs.
    pub fn watch(&mut self, unit: &Unit) -> invoke::Result<(BTreeSet<String>, BTreeSet<String>)> {
        let root = self.root;
        let unit = normalized(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
        let paths = inputs::paths_seen(&unit, root, self.files, &mut self.seen)
            .map_err(|why| invoke::unreadable(&unit, &why))?;
        let watch = if crate::tools::shares_project_walk(unit.tool) {
            let candidates = self.project_walk(&unit)?.clone();
            WatchPaths::with_candidates(&unit, root, &paths, self.files, candidates)?
        } else {
            WatchPaths::of(&unit, root, &paths, self.files)?
        };
        Ok((watch.names, watch.configs))
    }

    fn project_walk(&mut self, unit: &Unit) -> invoke::Result<&BTreeSet<String>> {
        if self.project_walk.is_none() {
            self.project_walk = Some(
                inputs::baseline::project_candidates(self.root)
                    .map_err(|why| invoke::unreadable(unit, &why))?,
            );
        }
        Ok(self
            .project_walk
            .as_ref()
            .expect("the candidate walk succeeded"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::check::Tool;

    #[test]
    fn typescript_units_share_discovery_only_within_one_observation() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        for folder in ["a", "b"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("source.ts"), "export {}\n").unwrap();
        }
        let mut before = PublicationInputs::new(root, &[]);
        let (watched, _) = before.watch(&typescript("a")).unwrap();
        assert!(watched.contains("a/source.ts"));
        assert!(watched.contains("b/source.ts"));

        std::fs::write(root.join("b/extra.ts"), "export {}\n").unwrap();
        let (stable, _) = before.watch(&typescript("b")).unwrap();
        assert!(stable.contains("b/source.ts"));
        assert!(!stable.contains("b/extra.ts"));

        let mut after = PublicationInputs::new(root, &[]);
        let (updated, _) = after.watch(&typescript("b")).unwrap();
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
            clippy: Default::default(),
            incremental: false,
        }
    }
}
