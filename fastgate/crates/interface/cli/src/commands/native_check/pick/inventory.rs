//! Exclude incidental paths only after discovering the native tools' configuration.
//! A tool can still add its own discovered inputs to the publication baseline.

use super::Pick;
use fastgate_workspace::config::Loaded;
use std::collections::BTreeSet;
use std::path::Path;

impl Pick {
    pub(super) fn project_inventory(mut self, loaded: &Loaded) -> Self {
        let rules = &loaded.project.fastignore;
        if rules.is_empty() {
            return self;
        }
        // A named tool, project file or direct file operand is required even when
        // a project rule excludes the folder above it.
        let mut required = BTreeSet::new();
        for picked in &self.units {
            let unit = &loaded.config.checks[&picked.name].unit;
            let paths = unit
                .paths
                .iter()
                .chain(&unit.executable)
                .chain(&unit.project_file);
            required.extend(paths.map(|path| Path::new(&unit.root).join(path)));
        }
        let keep = |name: &String| {
            let path = Path::new(name);
            !rules.skips(path, false)
                || self.configuration.contains(name)
                || required.contains(path)
                || loaded.compiled.readers(name).next().is_some()
                || loaded.compiled.database_readers(name).next().is_some()
        };
        self.paths.retain(keep);
        self.files.retain(keep);
        self.tracked.retain(keep);
        self
    }
}
