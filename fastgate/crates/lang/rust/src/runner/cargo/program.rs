//! A later build can replace a harness between two starts of the same target.

use super::Binary;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run::PROGRAM_REPLACED};
use fastgate_run::contract::{Executed, RunCtx};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(in crate::runner) struct Replacements(Arc<Mutex<Starts>>);

#[derive(Default)]
struct Starts {
    first: Vec<String>,
    more: usize,
}

// Adding a hard link changes the inode's change time without replacing the program.
fn changed(before: &Identity, now: &Identity) -> bool {
    before.device() != now.device()
        || before.inode() != now.inode()
        || before.size() != now.size()
        || before.modified() != now.modified()
}

/// A checkout may link its harness to RAM. Check the program that will actually start.
pub(in crate::runner) fn executable_identity(path: &Path) -> Option<Identity> {
    let metadata = path.metadata().ok()?;
    metadata
        .is_file()
        .then(|| Identity::from_path(path, &metadata).ok())?
}

impl Binary {
    /// Check at launch, after any wait for a service. Nothing locks or copies a name
    /// on the ordinary path. The OS can still replace the program after this check.
    pub(in crate::runner) fn check_program(&self, case: Option<&str>) {
        let Some(before) = &self.original else { return };
        let current = executable_identity(Path::new(&self.executable));
        if current.as_ref().is_some_and(|now| changed(before, now)) {
            let mut starts = lock(&self.replacements.0);
            if starts.first.len() < 5 {
                let name = case.map_or_else(|| format!("listing {}", self.id), str::to_owned);
                starts.first.push(name);
            } else {
                starts.more += 1;
            }
        }
    }
}

impl Replacements {
    pub(in crate::runner) fn warn(&self, ctx: &RunCtx<'_>, run: &mut Executed) {
        let starts = lock(&self.0);
        if !starts.first.is_empty() {
            let mut cases = starts.first.join(", ");
            if starts.more != 0 {
                cases.push_str(&format!(" and {} more", starts.more));
            }
            let message = format!(
                "target `{}`: the test program changed between the build and these starts ({cases}). \
                 Results may mix different builds. Run again to test the current code.",
                ctx.target
            );
            let message = ctx.launcher.redact(&message);
            let warning = Diagnostic::warning(&PROGRAM_REPLACED, message);
            run.warnings.push(warning.about(ctx.target));
        }
    }
}
