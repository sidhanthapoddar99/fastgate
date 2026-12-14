//! A target's test database: one session, which the first case that runs opens, and a copy of the
//! database for each case.

use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::owned;
use fastgate_run::contract::RunCtx;
use fastgate_run::database::{Databases, Session};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub(super) struct Database<'p> {
    pub name: &'p str,
    pub by: Option<&'p dyn Databases>,
    pub ctx: &'p RunCtx<'p>,
    pub deadline: Instant,
    pub session: OnceLock<fastgate_diag::Result<Arc<dyn Session>>>,
}

impl Database<'_> {
    /// The target's session, or why it has none. The cases that start while the first one opens it
    /// wait for it, and none opens a second one after a failure.
    pub(super) fn session(&self) -> Result<&dyn Session, &Diagnostic> {
        let opened = self.session.get_or_init(|| {
            let _open = fastgate_base::trace::target_span("database", self.ctx.target);
            let by = self.by.ok_or_else(|| {
                Diagnostic::error(&codes::cli::INTERNAL, "this run serves no test database")
            })?;
            by.open(self.name, &self.ctx.run.env, self.deadline)
        });
        opened.as_deref().map_err(|why| &**why)
    }

    /// Ends the session once the last case has ended. A case that could not be seen to end may
    /// still use its copy, so the session then stays for a later collection.
    pub(super) fn close(self) -> Vec<Diagnostic> {
        match self.session.into_inner() {
            Some(Ok(session)) if !owned::launches_blocked() => session.close(),
            _ => Vec::new(),
        }
    }
}
