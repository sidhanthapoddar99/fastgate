//! Starting one producer in a Job home: the queue's first check, the producer created suspended
//! inside the home's Job, then the gate, which resumes it only from the final check's release.

use super::super::super::{Composed, Gate, Producer, Stream, texts::start_fault};
use crate::isolation::Unit;
use crate::isolation::job::producer::gate::{self, Suspended};
use crate::isolation::job::producer::telemetry::Watch;
use crate::isolation::job::{JobChild, Plan};
use crate::process::owned::{self, WorkPhase};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::io;
use std::path::Path;
use std::sync::Arc;

/// A producer created suspended, not yet let run.
struct Held {
    child: JobChild,
}

impl Suspended for Held {
    fn pid(&self) -> u32 {
        self.child.identity().pid
    }

    fn resume(&mut self) -> io::Result<()> {
        self.child.resume()
    }

    /// A producer that cannot be shown ended may still run unseen, so later starts are blocked.
    fn discard(&mut self) {
        if self.child.discard().is_err() {
            owned::block_launches();
        }
    }
}

/// Starts `composed` in `unit`'s Job, nested in `outer`'s when given. Every variable reaches the
/// tool through its environment block, so no name needs a shell to export it.
pub(super) fn start(
    unit: &Unit,
    outer: Option<&Unit>,
    composed: &Composed,
    cwd: &Path,
    gate: &mut Gate<'_>,
    watch: Option<Arc<Watch>>,
) -> fastgate_diag::Result<Producer> {
    let (program, args) = composed.words.split_first().ok_or_else(|| {
        Diagnostic::error(&code::CANNOT_START, "the producer has no executable").boxed()
    })?;
    let fault = |e: &io::Error| start_fault(program, e);
    let deadline = gate.deadline;
    gate::allowed(deadline).map_err(|e| fault(&e))?;
    if let Some(check) = gate.check {
        check(WorkPhase::Preflight, deadline, &mut || Ok(()))?;
    }
    let plan = Plan {
        program: Path::new(program),
        args,
        env: &composed.environment,
        cwd: Some(cwd),
        shares_output: false,
        low: composed.low,
    };
    let mut child = unit
        .start_job(outer, &plan, !composed.isolated, &composed.removed)
        .map_err(|e| fault(&e))?;
    let out = child.stdout.take().map(|s| Box::new(s) as Stream);
    let err = child.stderr.take().map(|s| Box::new(s) as Stream);
    let mut held = Held { child };
    gate::open(&mut held, deadline, gate.check, &mut *gate.placed, &fault)?;
    Ok(Producer {
        leader: crate::producer::Leader::in_job(held.child, watch),
        out,
        err,
        placing: std::time::Duration::ZERO,
    })
}
