//! What stands in one row of the table.

use crate::app::opened::{OpenTarget, Spot};
use crate::fmt::{self, UNKNOWN};
use crate::model::spent::{self, Own, Spent, before, own, started};
use crate::model::sum::Ratio;
use crate::theme::{Activity, Phase, Role, Theme};
use fastgate_status::{CommandRun, TargetCost, outcome};
use ratatui::text::Span;

/// Times under this are not worth a word.
const WORTH_MS: u64 = 1_000;

/// One number of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Told {
    /// It was measured, and there was none of it.
    None,
    /// Nobody recorded it.
    Unknown,
    Is(String),
}

impl Told {
    fn time(ms: Option<u64>) -> Self {
        match ms {
            None => Self::Unknown,
            Some(0) => Self::None,
            Some(ms) => Self::Is(fmt::took(ms)),
        }
    }

    fn threads(ratio: Ratio) -> Self {
        match ratio.cell(threads) {
            _ if ratio == Ratio::Exact(0.0) => Self::None,
            None => Self::Unknown,
            Some(text) => Self::Is(text),
        }
    }

    pub(super) fn span(self, t: &Theme) -> Span<'static> {
        match self {
            Self::None => t.span(Role::Dim, "—"),
            Self::Unknown => t.span(Role::Dim, UNKNOWN),
            Self::Is(text) => Span::raw(text),
        }
    }
}

/// `0.0` would read as none.
fn threads(n: f64) -> String {
    match n < 0.05 {
        true => "<0.1".to_owned(),
        false => fmt::threads(n),
    }
}

/// The numbers of a row, from the busy threads to the whole time.
pub(super) fn numbers(run: &CommandRun, targets: &[OpenTarget<'_>], spot: Spot) -> [Told; 6] {
    let parts = run.parts.read().copied().unwrap_or_default();
    // Nobody measures fastgate's own processor time.
    let own = Ratio::Unknown;
    match spot {
        Spot::Startup => row(own, &Spent::startup(&parts)),
        Spot::Finishing => row(own, &Spent::finishing(&parts)),
        Spot::Whole => {
            let ran = targets.iter().any(|t| t.cost.is_some_and(started));
            let busy = if ran {
                spent::busy_whole(run)
            } else {
                Ratio::Exact(0.0)
            };
            row(busy, &Spent::run(run))
        }
        Spot::Target(at) => match targets[at].cost.filter(|cost| started(cost)) {
            Some(cost) => row(
                spent::busy(cost).map_or(Ratio::Unknown, Ratio::Exact),
                &Spent::target(cost),
            ),
            None => std::array::from_fn(|_| Told::None),
        },
    }
}

fn row(busy: Ratio, spent: &Spent) -> [Told; 6] {
    let [wait, build, test, others] = Activity::ALL.map(|on| Told::time(spent.on(on)));
    let whole = Told::time(Some(spent.whole));
    [Told::threads(busy), wait, build, test, others, whole]
}

/// What a person should know of a target beside its numbers, the most telling thing only. The
/// mouse over its row says all of it.
pub(super) fn note(target: &OpenTarget<'_>) -> Option<(Role, String)> {
    let Some(cost) = target.cost.filter(|cost| started(cost)) else {
        return Some((Role::Dim, "it never started".into()));
    };
    if own(cost) == Own::Unknown {
        let text = match cost.status.as_str() {
            outcome::INTERRUPTED => "it was stopped, its parts are unknown",
            _ => "its build and test times are unknown",
        };
        return Some((Role::Dim, text.into()));
    }
    let idle = cost.cpu.read().and_then(|cpu| cpu.waiting_ms).unwrap_or(0);
    let (role, text, ms) = held(cost)
        // A target that waits uses no processor, so a wait that is most of the idle time says why.
        .filter(|(_, _, ms)| ms.saturating_mul(2) >= idle)
        .unwrap_or_else(|| {
            let text = format!("used no processor for {}", fmt::took(idle));
            (Role::Warn, text, idle)
        });
    (ms >= WORTH_MS).then_some((role, text))
}

/// The longer of its two waits: for the build that another target of the run made for both, and
/// for the lock that a build of another command held.
fn held(cost: &TargetCost) -> Option<(Role, String, u64)> {
    let (phase, before) = before(cost);
    let shared = if phase == Phase::Waited { before } else { 0 };
    let lock = cost.phases.read().and_then(|p| p.lock_wait_ms).unwrap_or(0);
    let took = |ms| fmt::took(ms);
    match shared.max(lock) {
        0 => None,
        ms if ms == shared => {
            let text = format!("waited {} for the shared build", took(ms));
            Some((Role::Dim, text, ms))
        }
        ms => {
            let text = format!("waited {} for another build", took(ms));
            Some((Role::Warn, text, ms))
        }
    }
}
