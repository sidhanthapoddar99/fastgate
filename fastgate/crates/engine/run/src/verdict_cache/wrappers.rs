//! The programs that mise starts in place of a command, by a `[wrappers]` table of one of its config
//! files. Such a file can lie above the checkout or in the user's settings, where nothing else counts
//! it. So where a wrapper may stand before a command of a target, each config file that mise reads
//! counts. What the wrapper's own program does is not followed, and each run says so.

use super::Unkeyable;
use super::mise::unread;
use super::snapshot::Reader;
use fastgate_base::path::AskedPaths;
use fastgate_cache::declared::{MiseConfig, RunInputs, may_be_wrapped};
use fastgate_cache::input::{InputKind, declared_input};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// By each mise, the commands that some project wraps.
type Found = BTreeMap<PathBuf, BTreeSet<String>>;

/// The wrappers that stand before the commands of one target.
pub(super) struct Wrappers {
    found: Found,
    wrapped: BTreeSet<String>,
    by: BTreeSet<PathBuf>,
}

/// How many commands, and how many files, a message names.
const NAMED: usize = 5;

impl Wrappers {
    /// Those that may stand before a command that `inputs` found, in the look that `paths` is of.
    pub(super) fn of(inputs: &RunInputs, paths: &AskedPaths) -> Self {
        let mut found = Found::new();
        for path in inputs.stamps().iter().map(|stamp| stamp.key().0) {
            if let Some(mise) = may_be_wrapped(path, paths) {
                let name = path.file_name().map(|name| name.to_string_lossy().into());
                found.entry(mise).or_default().extend(name);
            }
        }
        Self {
            found,
            wrapped: BTreeSet::new(),
            by: BTreeSet::new(),
        }
    }

    /// Whether one of the config `files` of `mise` puts a program before such a command.
    pub(super) fn stand_in(&mut self, mise: &str, files: &BTreeMap<PathBuf, MiseConfig>) -> bool {
        let mise = fastgate_base::path::canonical(Path::new(mise)).ok();
        let Some(names) = mise.and_then(|mise| self.found.get(&mise)) else {
            return false;
        };
        let mut any = false;
        for (path, config) in files {
            if config.wraps.iter().any(|name| names.contains(name)) {
                self.wrapped.extend(config.wraps.iter().cloned());
                self.by.insert(path.clone());
                any = true;
            }
        }
        any
    }

    /// What a run tells of them.
    pub(super) fn told(self) -> Option<String> {
        (!self.by.is_empty()).then(|| tells(&self.wrapped, &self.by))
    }
}

impl Reader<'_> {
    /// Counts each of the config `files` whole, because a wrapper can use a setting of another one.
    pub(super) fn count_files<'f>(
        &self,
        inputs: &mut RunInputs,
        files: impl Iterator<Item = &'f PathBuf>,
    ) -> Result<(), Unkeyable> {
        let root = &self.loaded.root;
        let mut stamps = Vec::new();
        for path in files.filter(|path| !inputs.lists(path)) {
            let stamp = declared_input(root, path.clone(), InputKind::NativeContent);
            let stamp = stamp.map_err(|_| unread())?;
            stamps.push(stamp.relative_to(root));
        }
        inputs.include(stamps);
        Ok(())
    }
}

/// What a run tells of the wrappers of the commands `names` in the config files `by`.
fn tells(names: &BTreeSet<String>, by: &BTreeSet<PathBuf>) -> String {
    let named = |all: &mut dyn Iterator<Item = String>, len: usize| {
        let mut said: Vec<_> = all.take(NAMED).map(|name| format!("`{name}`")).collect();
        said.extend((len > NAMED).then(|| format!("{} more", len - NAMED)));
        said.join(", ")
    };
    format!(
        "mise starts {} through a wrapper, by the `[wrappers]` in {}. A pass counts these settings, \
         but not what the wrapper's own program does or reads. After a change there, run once with \
         `--no-cache`.",
        named(&mut names.iter().cloned(), names.len()),
        named(
            &mut by.iter().map(|path| path.display().to_string()),
            by.len()
        ),
    )
}

impl super::Run<'_> {
    /// Tells once in this run of the wrappers in `wrapped`. A `target` that always runs reuses no pass,
    /// so nothing can go unseen.
    pub(super) fn warn_wrapped(&mut self, target: &str, wrapped: Option<&String>) {
        if let Some(cause) = wrapped.filter(|_| !self.always_runs(target)) {
            let code = &fastgate_diag::codes::select::WRAPPER_UNSEEN;
            self.warn_once(code, None, cause);
        }
    }
}
