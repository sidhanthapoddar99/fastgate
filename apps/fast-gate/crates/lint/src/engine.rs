//! Runs many units at once within a core budget, and holds each tool to its share.
//!
//! Until the machine's queue gives a lease, the budget is the cores the caller names. Each unit
//! takes an equal share, and its tool is told to use no more; mypy, which checks on one thread,
//! takes one core.

use crate::result::UnitResult;
use crate::run::{Ctx, run};
use crate::tool::Tool;
use crate::unit::Unit;
use std::sync::{Condvar, Mutex};

/// Every unit's result, in the order of `units`. `ctx.threads` is ignored: each tool's share comes
/// from `cores`.
pub fn run_all(units: &[Unit], ctx: Ctx<'_>, cores: usize) -> Vec<UnitResult> {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let cores = cores.clamp(1, available);
    let lanes = units.len().clamp(1, cores);
    let share = (cores / lanes).max(1);
    let next = Mutex::new(0usize);
    let budget = Budget::new(cores);
    let results: Mutex<Vec<Option<UnitResult>>> = Mutex::new(vec![None; units.len()]);
    std::thread::scope(|s| {
        for lane in 0..lanes {
            let (next, budget, results) = (&next, &budget, &results);
            s.spawn(move || {
                let affinity = crate::process::set_lane(lane * share, share);

                while let Some(i) = take(next, units.len()) {
                    let need = need(units[i].tool, share);
                    budget.acquire(need);
                    let r = match &affinity {
                        Ok(()) => run(
                            &units[i],
                            Ctx {
                                threads: need,
                                ..ctx
                            },
                        ),
                        Err(e) => UnitResult::new(&units[i].name, units[i].tool.name()).not_run(
                            fast_gate_diag::Diagnostic::error(
                                &fast_gate_diag::codes::lint::TOOL_MISSING,
                                format!("the unit's core grant could not be applied: {e}"),
                            ),
                        ),
                    };
                    budget.release(need);
                    if let Ok(mut all) = results.lock() {
                        all[i] = Some(r);
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .zip(units)
        .map(|(r, u)| r.unwrap_or_else(|| lost(u)))
        .collect()
}

/// The cores a unit's tool uses: its share, or one for a tool that checks on one thread.
fn need(tool: Tool, share: usize) -> usize {
    if tool == Tool::Mypy { 1 } else { share }
}

/// The cores not yet taken. A unit waits until its tool's cores are free.
struct Budget {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Budget {
    fn new(cores: usize) -> Self {
        Self {
            free: Mutex::new(cores),
            freed: Condvar::new(),
        }
    }

    fn acquire(&self, need: usize) {
        let Ok(mut free) = self.free.lock() else {
            return;
        };
        while *free < need {
            match self.freed.wait(free) {
                Ok(f) => free = f,
                Err(_) => return,
            }
        }
        *free -= need;
    }

    fn release(&self, need: usize) {
        if let Ok(mut free) = self.free.lock() {
            *free += need;
        }
        self.freed.notify_all();
    }
}

/// The next unit to run, or `None` when every unit has been taken.
fn take(next: &Mutex<usize>, len: usize) -> Option<usize> {
    let mut n = next.lock().ok()?;
    (*n < len).then(|| {
        *n += 1;
        *n - 1
    })
}

/// A unit left with no result, which only a poisoned lock can cause: not run, never passed.
fn lost(unit: &Unit) -> UnitResult {
    UnitResult::new(&unit.name, unit.tool.name()).not_run(fast_gate_diag::Diagnostic::error(
        &fast_gate_diag::codes::lint::TOOL_OUTPUT,
        format!("{}: the unit's run stopped without a result", unit.name),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_budget_never_lends_more_than_it_has() {
        let budget = Arc::new(Budget::new(4));
        let used = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            for need in [4, 1, 2, 3, 4, 1, 1] {
                let (budget, used, peak) = (&budget, &used, &peak);
                s.spawn(move || {
                    budget.acquire(need);
                    let now = used.fetch_add(need, Ordering::SeqCst) + need;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    used.fetch_sub(need, Ordering::SeqCst);
                    budget.release(need);
                });
            }
        });
        assert!(peak.load(Ordering::SeqCst) <= 4);
    }
}
