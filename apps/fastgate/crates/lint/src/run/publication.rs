//! Discover the inputs checked before and after a native command.

use super::{WatchPaths, invoke, normalized};
use crate::{inputs, tool::Tool, unit::Unit};
use std::collections::BTreeSet;
use std::path::Path;

/// Files the native checker can see beyond its declared Git inputs.
#[derive(PartialEq, Eq)]
pub struct CacheWatch {
    pub paths: BTreeSet<String>,
    pub configs: BTreeSet<String>,
}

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

    pub fn watch(
        &mut self,
        unit: &Unit,
        declared: bool,
    ) -> invoke::Result<(BTreeSet<String>, Option<CacheWatch>)> {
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
        let cache = declared.then(|| cache_watch(&unit, &watch));
        Ok((watch.names, cache))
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

fn cache_watch(unit: &Unit, watch: &WatchPaths) -> CacheWatch {
    let paths = if unit.tool == Tool::Tsc {
        watch
            .configs
            .iter()
            .chain(
                watch
                    .candidates
                    .iter()
                    .filter(|name| unit.from_root(name).is_some()),
            )
            .cloned()
            .collect()
    } else {
        watch.names.clone()
    };
    CacheWatch {
        paths,
        configs: watch.configs.clone(),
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
        let (watched, a) = before.watch(&typescript("a"), true).unwrap();
        assert!(watched.contains("a/source.ts"));
        assert!(watched.contains("b/source.ts"));
        assert!(a.unwrap().paths.contains("a/source.ts"));

        std::fs::write(root.join("b/extra.ts"), "export {}\n").unwrap();
        let (_, b) = before.watch(&typescript("b"), true).unwrap();
        let b = b.unwrap();
        assert!(b.paths.contains("b/source.ts"));
        assert!(!b.paths.contains("a/source.ts"));
        assert!(!b.paths.contains("b/extra.ts"));

        let mut after = PublicationInputs::new(root, &[]);
        let (_, updated) = after.watch(&typescript("b"), true).unwrap();
        assert!(updated.unwrap().paths.contains("b/extra.ts"));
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
