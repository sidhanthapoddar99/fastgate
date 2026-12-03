//! The costs and usable evidence of the probe or the check within one native unit.

use super::super::join;
use super::{Child, Cost, Log, Record, retention};
use fastgate_observe::{Act, QuestionLog};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Children {
    evidence: Evidence,
    pub(super) cost: Cost,
}

enum Evidence {
    Collecting(Collected),
    Refused(String),
    NotRecorded(String),
}

impl Default for Evidence {
    fn default() -> Self {
        Self::Collecting(Collected::default())
    }
}

#[derive(Default)]
struct Collected {
    logs: Vec<QuestionLog>,
    bytes: usize,
}

impl Children {
    pub(super) fn observe(&mut self, child: Child, budget: &mut retention::Retention) {
        let next = match (&mut self.evidence, child) {
            (Evidence::NotRecorded(_), _) => return,
            (_, Child::NotRecorded(why)) => Evidence::NotRecorded(why),
            (Evidence::Refused(_), _) => return,
            (_, Child::Refused(why)) => Evidence::Refused(why),
            (Evidence::Collecting(part), Child::Recorded(log)) => {
                if let Some(bytes) = budget.reserve(&log) {
                    part.bytes += bytes;
                    part.logs.push(log);
                    return;
                }
                Evidence::Refused(retention::REFUSAL.into())
            }
        };
        self.replace(next, budget);
    }

    pub(super) fn refuse(&mut self, why: &str, budget: &mut retention::Retention) {
        self.replace(Evidence::Refused(why.into()), budget);
    }

    fn replace(&mut self, next: Evidence, budget: &mut retention::Retention) {
        budget.release(self.bytes());
        self.evidence = next;
    }

    pub(super) fn bytes(&self) -> usize {
        match &self.evidence {
            Evidence::Collecting(part) => part.bytes,
            Evidence::Refused(_) | Evidence::NotRecorded(_) => 0,
        }
    }

    pub(super) fn record(self) -> Record {
        let mut cost = self.cost;
        let mut initial_execs = Vec::new();
        let log = match self.evidence {
            Evidence::Collecting(part) if part.logs.is_empty() => {
                Log::NotRecorded("no child of this part ran".into())
            }
            Evidence::Collecting(part) => {
                let started = Instant::now();
                initial_execs = part.logs.iter().filter_map(initial_exec).collect();
                let log = join::logs(part.logs).map_or_else(Log::Refused, Log::Recorded);
                let elapsed = started.elapsed();
                cost.elapsed += elapsed;
                cost.finish += elapsed;
                log
            }
            Evidence::Refused(why) => Log::Refused(why),
            Evidence::NotRecorded(why) => Log::NotRecorded(why),
        };
        Record {
            log,
            cost,
            initial_execs,
        }
    }
}

fn initial_exec(log: &QuestionLog) -> Option<PathBuf> {
    // Binding the measured helper removes its exec from the trace. Its loader questions
    // can still precede the first remaining exec, which belongs to the requested tool.
    let question = if log.recorded_launches().is_some() {
        log.questions().iter().find(|entry| entry.act == Act::Exec)
    } else {
        log.questions().first()
    }?;
    (question.act == Act::Exec && question.outcome.is_ok()).then(|| {
        question
            .base
            .directory()
            .join(&question.path)
            .components()
            .collect()
    })
}
