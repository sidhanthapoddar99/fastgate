//! One long stretch on few threads. The queue can prove it had room for waiting tests. For other
//! work it recorded only what was busy beside it when the grant changed.

use super::{Claim, Found, Next, Part, Rule, Sure, count, id};
use fastgate_analytics::commands::Command;
use fastgate_base::format::{bytes, duration, threads};
use fastgate_base::widths::{FewThreads, Kind, Saw, Width, Widths};
use std::time::Duration;

/// As for a report of a run on few threads, a minute rules out brief changes between stages.
const LONG_MS: u64 = 60_000;

struct Stretch {
    from_ms: u64,
    ms: u64,
    width: u32,
    why: String,
}

pub(super) fn found<'a>(runs: &[&'a Command]) -> Option<Found<'a>> {
    let one = |&run: &&'a Command| {
        let widths = run.widths.as_ref()?;
        let stretch = measured(widths).or_else(|| changes(widths))?;
        let time = Duration::from_millis(stretch.from_ms.saturating_add(stretch.ms));
        (time <= run.whole).then_some((run, stretch))
    };
    let (run, stretch) = runs.iter().filter_map(one).max_by_key(|(_, s)| s.ms)?;
    let run_id = id(run);
    let width = count(stretch.width as usize, "thread");
    let from = duration(stretch.from_ms);
    let claim = Claim {
        run,
        part: Part::PastTheWait,
        time: Duration::from_millis(stretch.ms),
    };
    Some(Found {
        rule: Rule::FewThreads,
        about: None,
        claims: vec![claim],
        title: format!("the queue counted only {width} for run {run_id} from {from}"),
        message: Box::new(move |_| stretch.why.clone()),
        evidence: format!("the queue kept this grant for {}", duration(stretch.ms)),
        sure: Sure::AtMost,
        why: "the time covers the small grant. A tool may have had no use for more threads".into(),
        next: Next::Run(run_id),
    })
}

/// The queue checked the memory, the CPU and the work waiting, also for a run that never grew.
fn measured(widths: &Widths) -> Option<Stretch> {
    let length = |few: &FewThreads| few.until_ms.saturating_sub(few.from_ms);
    let few = widths.few_threads.iter().max_by_key(|few| length(few))?;
    let ms = length(few);
    (ms >= LONG_MS).then(|| Stretch {
        from_ms: few.from_ms,
        ms,
        width: few.threads,
        why: format!(
            "The queue's memory estimate held ready work back. It saw {} idle cores and {} free. It estimated {} per test.",
            threads(few.idle.number()),
            bytes(few.free_bytes),
            bytes(few.test_bytes)
        ),
    })
}

/// Check only intervals that ended with a wider grant. A truncated history still has the full
/// intervals before the first missing change. Never extend its last grant to the end of the run.
fn changes(widths: &Widths) -> Option<Stretch> {
    let entries = &widths.entries;
    let mut peak = None;
    let check = |(i, pair): (usize, &[Width])| {
        let (now, next) = (pair[0], pair[1]);
        let ms = next.at_ms.saturating_sub(now.at_ms);
        if ms < LONG_MS
            || next.kind != Kind::Changed
            || next.threads <= now.threads
            || !matches!(now.kind, Kind::Started | Kind::Changed)
            || now.threads == 0
        {
            return None;
        }
        let most = *peak.get_or_insert_with(|| peak_grant(entries));
        let reading = |w: Width| quiet(w, now.threads, most);
        let (when, granted, used) = [next, now].into_iter().find_map(reading)?;
        let cause = changed(entries[..i].last(), now, next)?;
        let why = format!(
            "{cause} At {}, other runs held {} threads and all other work used {} cores. Check whether more jobs were ready.",
            duration(when),
            threads(granted),
            threads(used)
        );
        Some(Stretch {
            from_ms: now.at_ms,
            ms,
            width: now.threads,
            why,
        })
    };
    entries
        .windows(2)
        .enumerate()
        .filter_map(check)
        .max_by_key(|s| s.ms)
}

fn peak_grant(entries: &[Width]) -> u32 {
    entries
        .iter()
        .filter(|w| matches!(w.kind, Kind::Started | Kind::Changed))
        .map(|w| w.threads)
        .max()
        .unwrap_or_default()
}

/// Use the same quarter and half as the queue's own test, against recorded grants. Their sum can
/// exceed the machine's size, so report the readings themselves, never an inferred idle core count.
fn quiet(at: Width, width: u32, peak: u32) -> Option<(u64, f64, f64)> {
    let Saw {
        granted,
        busy,
        starting,
        others,
    } = at.queue_saw?;
    let own = f64::from(width);
    let grants = f64::from(peak).max(own + granted.number());
    let used = busy?.number() + others?.number();
    // Newly started jobs count against room for another such grant, not as measured CPU time.
    let light = (own + used) * 2.0 <= grants;
    let room = own * 2.0 + used + starting?.number() <= grants;
    (own * 4.0 <= grants && light && room).then_some((at.at_ms, granted.number(), used))
}

/// What changed in the grant itself. A larger memory grant does not prove physical memory ran out.
fn changed(before: Option<&Width>, now: Width, next: Width) -> Option<String> {
    if let Some(previous) = before
        && matches!(previous.kind, Kind::Started | Kind::Changed)
        && now.kind == Kind::Changed
        && previous.threads > now.threads
    {
        let fewer = count((previous.threads - now.threads) as usize, "thread");
        return Some(format!("The run gave back {fewer}."));
    }
    let added = match (now.runner_memory_bytes, next.runner_memory_bytes) {
        (Some(from), Some(to)) => to.checked_sub(from)?,
        (None, None) => next.memory_bytes.checked_sub(now.memory_bytes)?,
        _ => return None,
    };
    let each = added / u64::from(next.threads - now.threads);
    (each > 0).then(|| {
        format!(
            "Each extra thread came with {} more memory for checks.",
            bytes(each)
        )
    })
}
