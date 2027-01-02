//! The passes of checks that a tool makes and no runner does, such as a typecheck. Each is keyed,
//! stored, sampled and looked at again like a target's, under a name of its own in the run's
//! config. Its key holds the content of the files the tool opens and the names of the others, so an
//! edit in another language leaves the pass in place.

use super::snapshot::Snapshot;
use super::{Finished, Run, VerdictPass};
use crate::language::PassInputs;
use crate::session::{Report, TargetReport};
use crate::verdict::TargetStatus;
use fastgate_cache::declared::Opens;
use fastgate_cache::graph::CheckFiles;
use fastgate_cache::ordinary::{Cases, PassCounts};
use fastgate_reuse::compiled::CompiledInputs;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

/// What the key of one check holds beside its command and its environment.
#[derive(Clone)]
pub struct Check {
    pub inputs: PassInputs,
    pub opens: Opens,
    /// The run that a failure is remembered for. Two checks of the same files that differ in what
    /// changes no finding name the same one, so a failure of either ends the passes of both.
    pub failed: fastgate_workspace::config::Run,
    /// The files that the run keeps the check to, such as those that changed. `None` for all.
    pub over: Option<BTreeSet<String>>,
}

/// What one check that ran fresh showed.
pub struct Checked {
    pub status: TargetStatus,
    /// What it went over, when its tool came to its end and said so, whatever it found. A build
    /// that broke off has none.
    pub coverage: Option<Coverage>,
}

/// The files that a check covered, and every one that its tool says it read.
pub struct Coverage {
    /// Findings must appear on the next run too. A stored pass carries only file coverage.
    pub findings: bool,
    pub files: CheckFiles,
    pub read: BTreeSet<String>,
    /// What its build read, for a tool that is a build. Its result gets a stamp for each of these
    /// that the key does not hold.
    pub built: Option<CompiledInputs>,
}

impl<'a> Run<'a> {
    /// Makes this a run of tool checks, including any whose tool can no longer be keyed.
    pub fn with_checks(mut self, checks: BTreeMap<String, Check>) -> Self {
        self.native = true;
        self.checked = checks;
        self
    }

    /// Stores the pass of each clean check in `ran`, and compares those that were drawn for it.
    pub fn finish_checks(
        mut self,
        ran: BTreeMap<String, Checked>,
        cap: Result<(), String>,
    ) -> Finished {
        let log = self.dir.path().to_owned();
        let target = |(name, check): (&String, &Checked)| TargetReport {
            compiled_inputs: check.coverage.as_ref().and_then(|over| over.built.clone()),
            ..TargetReport::unmeasured(name, check.status, log.clone(), "a check is not measured")
        };
        let report = Report {
            targets: ran.iter().map(target).collect(),
            ..Report::default()
        };
        self.coverage = ran
            .into_iter()
            .filter_map(|(name, check)| Some((name, check.coverage?)))
            .collect();
        self.finish(&report, cap)
    }

    /// The pass that a clean check proves. Its record names the files that it covered, so a later
    /// run can say what a reused pass speaks for.
    pub(super) fn checked_pass(&self, check: &TargetReport) -> Option<VerdictPass> {
        // One that found something says what it covered too.
        if check.status != TargetStatus::Passed {
            return None;
        }
        let over = self.coverage.get(&check.name)?;
        if over.findings {
            return None;
        }
        let files = &over.files;
        let counts = PassCounts {
            passed: counted(files),
            skipped: 0,
        };
        Some(VerdictPass::new(self.run_id, counts, named(files)?))
    }

    /// A place that the check says it read or searched and that its key, taken at `before`, does not
    /// hold.
    pub(super) fn read_beside(&self, name: &str, before: &Snapshot) -> Option<String> {
        let (check, over) = (self.checked.get(name)?, self.coverage.get(name)?);
        let whole = before.inputs().whole();
        let root = before.files.root();
        let home = check.inputs.python.as_ref();
        let left_out = |path: &Path| {
            let mut folders = whole.unwatched().iter().map(|folder| root.join(folder));
            folders.any(|folder| path.starts_with(folder))
        };
        // The check names its files without `..`, and the build as the compiler wrote them. The stamp
        // of each follows the links before a `..`.
        let built = over.built.as_ref().map(|built| &built.files);
        let built: HashSet<PathBuf> = built
            .into_iter()
            .flat_map(|files| files.keys())
            .map(|path| fastgate_base::path::lexical(path))
            .collect();
        let held = |path: &Path| {
            // Every name in the checkout counts, so a folder or a place with nothing yet is held.
            // A link leads elsewhere, so its name alone holds nothing.
            let nothing = !path.is_file() && !path.is_symlink();
            let named = path.starts_with(root) && nothing || whole.answers_for(path);
            named && !left_out(path)
                || home.is_some_and(|home| path.starts_with(home))
                || check.inputs.files.iter().any(|file| file == path)
                || built.contains(path)
        };
        // A tool that said nothing could have opened every file it was given.
        let possible = over.files.covered.iter().chain(&over.files.unknown);
        let covered = possible.map(|path| self.loaded.root.join(path));
        // Built again from its parts, a path has one spelling.
        let read = over
            .read
            .iter()
            .map(|path| Path::new(path).components().collect());
        let path = covered.chain(read).find(|path| !held(path))?;
        Some(match path.strip_prefix(root) {
            Ok(relative) => self
                .visible_ignored(relative)
                .unwrap_or_else(|| "1 protected file".into()),
            Err(_) => self.redactor().apply(&path.display().to_string()),
        })
    }
}

/// What a pass over `files` counts. That none of the files is the check's is one answer too.
pub(super) fn counted(files: &CheckFiles) -> NonZeroUsize {
    NonZeroUsize::new(files.supplied()).unwrap_or(NonZeroUsize::MIN)
}

/// Keep a plain list when every file was checked, including for project-file tools.
pub(super) fn named(files: &CheckFiles) -> Option<Cases> {
    let names = if files.left_out.is_empty() && files.unknown.is_empty() {
        serde_json::to_string(&files.covered)
    } else {
        serde_json::to_string(files)
    };
    names.ok().map(Cases::named)
}

/// What a reused check reported about each file.
pub fn checked_files(cases: &str) -> Option<CheckFiles> {
    if cases.starts_with('[') {
        return Some(CheckFiles {
            covered: serde_json::from_str(cases).ok()?,
            ..CheckFiles::default()
        });
    }
    serde_json::from_str(cases).ok()
}
