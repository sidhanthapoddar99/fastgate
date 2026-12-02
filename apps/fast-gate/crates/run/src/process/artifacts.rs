//! Fingerprint the exact test programs selected by the runner.

use super::{Launcher, lock};
use fast_gate_observe::{
    InputKind, forbidden,
    ordinary::{InputStamp, declared_input, inputs_match},
    probe,
};
use std::{
    collections::BTreeSet,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const CHECK_BUDGET: Duration = Duration::from_secs(2);
const MAX_PROGRAMS: usize = 1024;

#[derive(Default)]
pub(super) struct Capture {
    root: Option<PathBuf>,
    refused: std::sync::atomic::AtomicBool,
    before: Mutex<Vec<InputStamp>>,
}

impl Launcher {
    pub(crate) fn with_artifact_capture(mut self, root: &Path, enabled: bool) -> Self {
        self.artifacts.root = enabled.then(|| root.to_owned());
        self
    }

    pub(crate) fn captures_artifacts(&self) -> bool {
        self.artifacts.root.is_some()
            && !self
                .artifacts
                .refused
                .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn refuse_artifacts(&self) {
        self.artifacts
            .refused
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn capture_executables(&self, paths: BTreeSet<PathBuf>) -> bool {
        let Some(root) = self.artifacts.root.clone() else {
            return false;
        };
        if paths.len() > MAX_PROGRAMS
            || paths.iter().any(|path| {
                !path.is_absolute()
                    || self.redactor.apply(&path.to_string_lossy()) != path.to_string_lossy()
            })
        {
            return false;
        }
        let until = Instant::now() + CHECK_BUDGET;
        if let Ok(Some(stamps)) =
            probe::within(until, move || executable_stamps(&root, paths, until))
        {
            let complete = !stamps.is_empty();
            *lock(&self.artifacts.before) = stamps;
            return complete;
        }
        false
    }

    pub(crate) fn keep_executables(&self, stamps: Vec<InputStamp>) {
        if self.captures_artifacts()
            && stamps.len() <= MAX_PROGRAMS
            && stamps.iter().all(|input| {
                let path = input.key().0.to_string_lossy();
                self.redactor.apply(&path) == path
            })
        {
            *lock(&self.artifacts.before) = stamps;
        }
    }

    pub(crate) fn artifacts(&self) -> Vec<InputStamp> {
        if !self.captures_artifacts() {
            return Vec::new();
        }
        let Some(root) = self.artifacts.root.clone() else {
            return Vec::new();
        };
        let stamps = std::mem::take(&mut *lock(&self.artifacts.before));
        let until = Instant::now() + CHECK_BUDGET;
        probe::within(until, move || {
            let physical = root.canonicalize().ok()?;
            inputs_match(&root, &stamps, until).then(|| {
                stamps
                    .into_iter()
                    .map(|stamp| stamp.relative_to(&root).relative_to(&physical))
                    .collect()
            })
        })
        .ok()
        .flatten()
        .unwrap_or_default()
    }
}

pub(crate) fn executable_stamps(
    root: &Path,
    paths: BTreeSet<PathBuf>,
    until: Instant,
) -> Option<Vec<InputStamp>> {
    let root = root.canonicalize().ok()?;
    if paths.len() > MAX_PROGRAMS {
        return None;
    }
    let mut stamps = BTreeSet::new();
    for path in paths {
        probe::remaining(until).ok()?;
        if forbidden(&path) {
            return None;
        }
        let canonical = path.canonicalize().ok()?;
        if forbidden(&canonical) {
            return None;
        }
        let meta = canonical.metadata().ok()?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
        if canonical != path {
            stamps.insert(declared_input(&root, canonical, InputKind::FileBytes).ok()?);
        }
        stamps.insert(declared_input(&root, path, InputKind::FileBytes).ok()?);
    }
    Some(stamps.into_iter().collect())
}
