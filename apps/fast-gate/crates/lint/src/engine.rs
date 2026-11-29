//! Run units concurrently in disjoint CPU lanes and return results in input order.

use crate::result::UnitResult;
use crate::run::{Ctx, run};
use crate::tool::Tool;
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use std::sync::Mutex;

pub fn run_all(units: &[Unit], ctx: Ctx<'_>, cores: usize) -> Vec<UnitResult> {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let cores = cores.clamp(1, available);
    let lanes = units.len().clamp(1, cores);
    let share = cores / lanes;
    let work = Work {
        units,
        next: Mutex::new(0),
        results: Mutex::new(vec![None; units.len()]),
    };
    std::thread::scope(|s| {
        for lane in 0..lanes {
            let work = &work;
            s.spawn(move || work.lane(ctx, lane * share, share));
        }
    });
    work.results
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .into_iter()
        .zip(units)
        .map(|(r, u)| r.unwrap_or_else(|| lost(u)))
        .collect()
}

struct Work<'a> {
    units: &'a [Unit],
    next: Mutex<usize>,
    results: Mutex<Vec<Option<UnitResult>>>,
}

impl Work<'_> {
    fn lane(&self, ctx: Ctx<'_>, offset: usize, share: usize) {
        let affinity = crate::process::set_lane(offset, share);
        while let Some(index) = self.take() {
            let unit = &self.units[index];
            let threads = if unit.tool == Tool::Mypy { 1 } else { share };
            let result = match &affinity {
                Ok(()) => run(unit, Ctx { threads, ..ctx }),
                Err(e) => UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
                    &code::TOOL_MISSING,
                    format!("the unit's core grant could not be applied: {e}"),
                )),
            };
            self.results.lock().unwrap_or_else(|p| p.into_inner())[index] = Some(result);
        }
    }

    fn take(&self) -> Option<usize> {
        let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
        (*next < self.units.len()).then(|| {
            *next += 1;
            *next - 1
        })
    }
}

fn lost(unit: &Unit) -> UnitResult {
    UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
        &code::TOOL_OUTPUT,
        format!("{}: the unit's run stopped without a result", unit.name),
    ))
}
