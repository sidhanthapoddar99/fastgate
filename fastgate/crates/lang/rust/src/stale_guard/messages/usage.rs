//! Remember Cargo's units only for a lane that fastgate owns. The guard
//! resolves uplifted workspace binaries back to their actual unit folders.

use super::super::Session;
use crate::builds::old::days;
use fastgate_run::placement::Placement;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(in crate::stale_guard) struct Usage {
    lane: PathBuf,
    compiled: bool,
    named: BTreeMap<PathBuf, String>,
}

impl Session {
    pub(crate) fn track_lane(&mut self, placement: Option<&Placement>) {
        if let Some(Placement::Lane(lane)) = placement
            && self.build_dir == crate::builds::lane::build_dir(&lane.dir)
        {
            self.usage = Some(Usage {
                lane: lane.dir.clone(),
                ..Usage::default()
            });
        }
    }

    pub(crate) fn keep_units(&mut self) {
        let Some(used) = self.usage.take() else {
            return;
        };
        days::record(&used.lane, used.compiled, used.named);
    }
}

impl Usage {
    pub(in crate::stale_guard) fn artifact(
        &mut self,
        root: &Path,
        fresh: bool,
        name: &str,
        files: &[PathBuf],
    ) {
        self.compiled |= !fresh;
        for file in files {
            if let Some(out) = file.parent() {
                self.output(root, out, name);
            }
        }
    }

    pub(in crate::stale_guard) fn output(&mut self, root: &Path, out: &Path, name: &str) {
        if out.ends_with("out")
            && let Some(dir) = out.parent()
            && let Ok(key) = dir.strip_prefix(root)
        {
            self.keep(key, name);
        }
    }

    pub(in crate::stale_guard) fn keep(&mut self, key: &Path, name: &str) {
        if days::unit_key(key) {
            self.named.insert(key.to_owned(), name.replace('-', "_"));
        }
    }
}
