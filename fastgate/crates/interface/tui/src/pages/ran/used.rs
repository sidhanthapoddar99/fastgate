//! What a run used of the threads and the memory it was given, how much of them stood idle, and
//! what it wrote.

use super::{NOT_KEPT, head};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::run_written;
use crate::model::spent;
use crate::model::sum::{Ratio, Sum};
use crate::pages::opened::facts;
use crate::pages::said::{Said, Tip};
use crate::theme::Role;
use crate::widgets::{bar, label, told};
use fastgate_status::{AllowedThreads, CommandRun};
use ratatui::text::{Line, Span};

/// The longest bar, so the words beside it keep their room.
const BAR: u16 = 24;

pub(super) fn lines(cx: &Cx<'_>, run: &CommandRun, (width, names): (u16, u16)) -> Said {
    let mut said = Said::default();
    said.add(head(cx, "What it used", width));
    let place = (width, names);
    let busy = Busy::of(run);
    let shares = busy.share().map(|share| vec![(share, Role::Measure)]);
    said.join(line(
        cx,
        ("Threads", busy.says()),
        shares,
        place,
        busy.tip(),
    ));
    said.join(line(
        cx,
        ("Idle", busy.idle_says()),
        None,
        place,
        busy.tip(),
    ));
    let memory = Memory::of(run);
    said.join(line(
        cx,
        ("Memory", memory.says()),
        memory.shares(),
        place,
        memory.tip(),
    ));
    let (written, bytes) = (run_written(run), run.written());
    let tip = written_tip(run, &written);
    let says = match written.unknown() && bytes.off_ssd().known == 0 {
        true => NOT_KEPT.to_owned(),
        false => bytes.shown(fmt::disk).line(),
    };
    said.join(line(cx, ("Written", says), None, place, tip));
    said
}

/// A name, its bar where there is a whole to hold it against, and the words. The words go under
/// the bar where the line has no room for both.
fn line(
    cx: &Cx<'_>,
    (name, says): (&str, String),
    shares: Option<Vec<(f64, Role)>>,
    (width, names): (u16, u16),
    tip: Tip,
) -> Said {
    let t = cx.theme;
    let mut said = Said::default();
    let room = width.saturating_sub(names);
    let Some(shares) = shares else {
        for line in told(t, name, &says, width, names) {
            said.told(line, tip.clone());
        }
        return said;
    };
    let shares: Vec<_> = shares
        .iter()
        .map(|(s, role)| (*s, t.style(*role)))
        .collect();
    let free = usize::from(room).saturating_sub(fmt::cells(&says) + 2);
    let beside = free >= usize::from(BAR / 3);
    let cells = if beside {
        free.min(BAR.into())
    } else {
        usize::from(room.min(BAR))
    };
    let mut value = bar::parts(t, &shares, u16::try_from(cells).unwrap_or(BAR));
    if beside {
        value.push(Span::raw(format!("  {says}")));
        said.told(label(t, name, names, value), tip);
        return said;
    }
    for line in told(t, name, &says, width, names) {
        said.told(line, tip.clone());
    }
    said.told(label(t, "", names, value), tip);
    said
}

/// The processor time of a run against the threads it was allowed.
struct Busy {
    /// The threads it kept busy while it built and tested.
    busy: Ratio,
    allowed: Option<AllowedThreads>,
    worked_ms: u64,
    cpu_ms: Option<u64>,
}

impl Busy {
    fn of(run: &CommandRun) -> Self {
        Self {
            busy: spent::busy_run(run),
            allowed: run.allowed_threads,
            worked_ms: spent::worked(run).unwrap_or(0),
            cpu_ms: spent::processor(run).sum(),
        }
    }

    /// `24`, or `4 to 12` when they changed.
    fn held(&self) -> Option<String> {
        let AllowedThreads { least, most, .. } = self.allowed?;
        Some(match least == most {
            true => most.to_string(),
            false => format!("{least} to {most}"),
        })
    }

    /// How much of the thread time it held was work: what [`Self::idle`] leaves.
    fn share(&self) -> Option<f64> {
        let (idle, held) = self.idle()?;
        (held > 0).then(|| 1.0 - idle as f64 / held as f64)
    }

    fn says(&self) -> String {
        match (&self.busy, self.held()) {
            (Ratio::Unknown, _) => NOT_KEPT.to_owned(),
            (busy, Some(held)) => {
                format!("{} of {held} busy on average", busy.show(fmt::threads))
            }
            (busy, None) => format!("{} busy on average", busy.show(fmt::threads)),
        }
    }

    /// The thread time it held and did not use, and all that it held.
    fn idle(&self) -> Option<(u64, u64)> {
        let Ratio::Exact(_) = self.busy else {
            return None;
        };
        let held = self.allowed?.thread_ms;
        Some((held.saturating_sub(self.cpu_ms?), held))
    }

    fn idle_says(&self) -> String {
        let idle = self.idle();
        match idle.and_then(|(idle, held)| Some((idle, fmt::percent(idle, held)?))) {
            Some((idle, share)) => format!(
                "{share} of the thread time it held, {} in all",
                fmt::took(idle)
            ),
            None if self.allowed.is_none() => format!("{NOT_KEPT}: how many threads it held"),
            None => NOT_KEPT.to_owned(),
        }
    }

    fn tip(&self) -> Tip {
        let held = self.held().map(|held| format!("{held} at once"));
        Tip::new("Threads")
            .fact("Busy", self.says())
            .fact("Held", held.unwrap_or_else(|| NOT_KEPT.to_owned()))
            .maybe("Idle", self.idle().map(|_| self.idle_says()))
            .maybe(
                "Processor",
                self.cpu_ms
                    .map(|ms| format!("{} of its time", fmt::took(ms))),
            )
            .fact(
                "Worked",
                format!("{} of building and testing", fmt::took(self.worked_ms)),
            )
    }
}

/// The memory of a run's targets: on average while it worked, and the most that one of them took.
struct Memory {
    average: Option<u64>,
    peak: Option<(u64, String)>,
    given: Option<u64>,
}

impl Memory {
    fn of(run: &CommandRun) -> Self {
        Self {
            average: average(run),
            peak: facts::peak(run).map(|(bytes, by)| (bytes, by.to_owned())),
            given: run.grant_bytes.filter(|n| *n > 0),
        }
    }

    /// The average, then what the most takes beyond it.
    fn shares(&self) -> Option<Vec<(f64, Role)>> {
        let given = self.given? as f64;
        let peak = self.peak.as_ref()?.0;
        let average = self.average.unwrap_or(0).min(peak);
        let share = |bytes: u64| bytes as f64 / given;
        Some(vec![
            (share(average), Role::Measure),
            (share(peak - average), Role::Info),
        ])
    }

    fn says(&self) -> String {
        let of = self.given.map(|n| format!(" of {}", fmt::gib(n)));
        let of = of.unwrap_or_default();
        match (self.average, &self.peak) {
            (Some(average), Some((peak, _))) => format!(
                "{} on average, {} at most{of}",
                fmt::gib(average),
                fmt::gib(*peak)
            ),
            (None, Some((peak, _))) => format!("{} at most{of}", fmt::gib(*peak)),
            (Some(average), None) => format!("{} on average{of}", fmt::gib(average)),
            (None, None) => NOT_KEPT.to_owned(),
        }
    }

    fn tip(&self) -> Tip {
        let kept = |bytes: Option<u64>| bytes.map_or_else(|| NOT_KEPT.to_owned(), fmt::gib);
        let most = self.peak.as_ref();
        let most = most.map(|(bytes, by)| format!("{}, by the check {by}", fmt::gib(*bytes)));
        Tip::new("Memory")
            .fact("Average", kept(self.average))
            .fact("Most", most.unwrap_or_else(|| NOT_KEPT.to_owned()))
            .fact("Given", kept(self.given))
    }
}

/// The memory of all targets together, on average over the time the run built and tested. `None`
/// when one that ran was not measured, because the sum without it would be too small.
pub(crate) fn average(run: &CommandRun) -> Option<u64> {
    let parts = run.parts.read()?;
    let worked = u128::from(parts.built_ms + parts.tested_ms);
    let ran = run.targets.iter().filter(|t| t.wall_ms > 0);
    let held = ran.map(|t| Some(u128::from(t.average_bytes?) * u128::from(t.wall_ms)));
    let held: u128 = held.sum::<Option<u128>>()?;
    u64::try_from(held.checked_div(worked)?).ok()
}

fn written_tip(run: &CommandRun, written: &Sum) -> Tip {
    let mut by: Vec<(u64, &str)> = run
        .targets
        .iter()
        .filter_map(|t| Some((t.writes.read()?.bytes, t.target.as_str())))
        .collect();
    by.sort_unstable_by(|a, b| b.cmp(a));
    let all = match written.unknown() {
        true => NOT_KEPT.to_owned(),
        false => written.show(fmt::disk),
    };
    let most = by.first().filter(|(bytes, _)| *bytes > 0 && by.len() > 1);
    let most = most.map(|(bytes, by)| format!("{} by {by}", fmt::disk(*bytes)));
    Tip::new(Line::raw("Written to disk"))
        .fact("In all", all)
        .maybe("Most", most)
}
