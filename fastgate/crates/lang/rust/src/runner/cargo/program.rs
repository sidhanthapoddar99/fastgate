//! A later build can replace a harness between two starts of the same target.

use super::Binary;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run::PROGRAM_REPLACED};
use fastgate_run::contract::{Executed, RunCtx};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(in crate::runner) struct Replacements(Arc<Mutex<BTreeSet<String>>>);

impl Binary {
    /// Check at launch, after any wait for a service. Nothing locks or copies a name
    /// on the ordinary path. The OS can still replace the program after this check.
    pub(in crate::runner) fn check_program(&self, case: Option<&str>) {
        let Some(before) = &self.original else { return };
        let current = Identity::of_plain_file(Path::new(&self.executable));
        if current.as_ref().is_some_and(|now| now != before) {
            let name = case.map_or_else(|| format!("listing {}", self.id), str::to_owned);
            lock(&self.replacements.0).insert(name);
        }
    }
}

impl Replacements {
    pub(in crate::runner) fn warn(&self, ctx: &RunCtx<'_>, run: &mut Executed) {
        let names = lock(&self.0);
        if !names.is_empty() {
            let cases = names
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let message = format!(
                "target `{}`: the test program changed between the build and these starts ({cases}). \
                 Results may mix different builds. Run again to test the current code.",
                ctx.target
            );
            run.warnings.push(Diagnostic::warning(
                &PROGRAM_REPLACED,
                ctx.launcher.redact(&message),
            ));
        }
    }
}
