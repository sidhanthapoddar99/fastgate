//! The key numbers of the page. Each context line is the one thing that most needs to be said of
//! its number: what is wrong when something is, else what comes next.

use super::live::{self, Left, Starts};
use super::say;
use crate::cx::{Cx, Gap, Width, disks_of};
use crate::fmt;
use crate::pages::Tile;
use crate::say::fitting;
use crate::theme::{Role, Theme};
use crate::widgets::gap;
use fastgate_status::{Running, Switch, Waiting};
use ratatui::text::Span;

type Words = (&'static str, Span<'static>, Span<'static>);

pub(super) fn all(
    cx: &Cx<'_>,
    runs: &[&Running],
    waits: &[&Waiting],
    missing: Option<&Gap>,
) -> Vec<Tile> {
    let compact = cx.width == Width::Compact;
    let widths: &[u16] = if compact {
        &[16, 18, 20, 25]
    } else {
        &[19, 22, 26, 21, 31]
    };
    // The text of a key number stays two cells short of the next one.
    let room = |at: usize| usize::from(widths[at]) - 2;
    let rate = disk_rate(cx);
    let mut words = vec![
        running(cx, runs, missing, room(0)),
        waiting(cx, waits, missing, room(1)),
        processor(cx, room(2)),
        memory(cx, room(3)),
    ];
    if compact {
        let last = &mut words[3];
        last.0 = "Memory, disk";
        last.2 = cx.theme.span(Role::Dim, writing_short(&rate));
    } else {
        words.push(writing(cx, rate, room(4)));
    }
    let heads: Vec<_> = words
        .iter()
        .map(|w| w.0)
        .zip(widths.iter().copied())
        .collect();
    let told = words.into_iter().map(|(_, v, c)| (v.into(), c.into()));
    Tile::row(&heads, told)
}

/// The disk's speed under the memory, where there is no room for a number of its own.
fn writing_short(rate: &Result<Option<u64>, Gap>) -> String {
    match rate {
        Ok(Some(rate)) => format!("writing {}/s", fmt::disk(*rate)),
        Ok(None) | Err(Gap::Nothing(_) | Gap::Unknown(_)) => "disk speed unknown".into(),
        Err(Gap::Reading) => "disk reading…".into(),
    }
}

/// `3 runs`, or `none`: a zero that was read.
fn runs_of(t: &Theme, n: usize, missing: Option<&Gap>) -> Span<'static> {
    match missing {
        Some(missing) => gap(t, missing),
        None if n == 0 => Span::raw("none"),
        None => Span::raw(fmt::count(n as u64, "run", "runs")),
    }
}

fn running(cx: &Cx<'_>, runs: &[&Running], missing: Option<&Gap>, room: usize) -> Words {
    let t = cx.theme;
    let context = cx.queue().map_or_else(
        |_| Span::default(),
        |q| {
            let gone = live::gone(q, cx.now_ms);
            let lefts: Vec<Left> = runs.iter().map(|r| live::left(r, gone)).collect();
            let alarm = |n: usize, long: &str, short: &str| {
                let text = fitting(&[format!("! {n} {long}"), format!("! {n} {short}")], room);
                t.span(Role::Warn, text)
            };
            let dead = runs.iter().filter(|r| !r.holder_alive).count();
            let over = lefts.iter().filter(|l| matches!(l, Left::Over(_))).count();
            let unknown = lefts.iter().filter(|l| **l == Left::Unknown).count();
            match () {
                () if dead > 0 => alarm(dead, "stuck", "stuck"),
                () if !q.damaged.is_empty() => {
                    alarm(q.damaged.len(), "cannot be read", "unreadable")
                }
                () if over > 0 => alarm(over, "over its time", "over time"),
                () if runs.is_empty() => Span::default(),
                // The rows say which ones have no usual time.
                () if unknown == runs.len() => Span::default(),
                () if unknown > 0 => t.span(Role::Dim, format!("{} on time", runs.len() - unknown)),
                () if runs.len() == 1 => t.span(Role::Dim, "on time"),
                () => t.span(Role::Dim, "all on time"),
            }
        },
    );
    ("Running", runs_of(t, runs.len(), missing), context)
}

fn waiting(cx: &Cx<'_>, waits: &[&Waiting], missing: Option<&Gap>, room: usize) -> Words {
    let t = cx.theme;
    let value = runs_of(t, waits.len(), missing);
    let fits = |long: &str, short: &str| fitting(&[long.to_owned(), short.to_owned()], room);
    let context = match (cx.queue(), waits.first()) {
        (Ok(q), _) if q.memory_start_block.is_some() => {
            t.span(Role::Warn, fits("! nothing can start", "! none can start"))
        }
        (Ok(q), Some(first)) => {
            let gone = live::gone(q, cx.now_ms);
            let text = match live::starts(first, gone) {
                Starts::Now => "next starts now".into(),
                Starts::Soon => fits("next at any moment", "next any moment"),
                Starts::In(ms) => {
                    let ms = say::about(ms);
                    fits(&format!("earliest start {ms}"), &format!("earliest {ms}"))
                }
                // The row says that nobody knows when, and its detail says why.
                Starts::Unknown => {
                    let waited = say::rough(first.waited_ms.saturating_add(gone));
                    fits(&format!("first waits {waited}"), &format!("waits {waited}"))
                }
            };
            t.span(Role::Dim, text)
        }
        _ => Span::default(),
    };
    ("Waiting", value, context)
}

fn processor(cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let (value, context) = match cx.machine() {
        Err(missing) => (gap(t, &missing), own(cx, room, processor_share)),
        Ok(m) => match m.busy_threads {
            None => (
                t.span(Role::Dim, fmt::UNKNOWN),
                t.span(Role::Dim, "needs two readings"),
            ),
            Some(busy) => {
                let share = busy / f64::from(m.threads.max(1)) * 100.0;
                let long = format!(
                    "{share:.0}%, {} of {} threads",
                    fmt::threads(busy),
                    m.threads
                );
                let short = format!("{share:.0}% of {} threads", m.threads);
                let text = fitting(&[long, short], room);
                (Span::raw(text), own(cx, room, processor_share))
            }
        },
    };
    ("Processor", value, context)
}

fn memory(cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let value = match cx.machine() {
        Err(missing) => gap(t, &missing),
        Ok(m) => {
            let used = m.memory_total.saturating_sub(m.memory_available);
            Span::raw(fmt::gib_of(used, m.memory_total))
        }
    };
    ("Memory", value, own(cx, room, memory_share))
}

/// What fastgate uses, and whether that is all of it or a floor.
type Used = (String, bool);

fn processor_share(s: &fastgate_status::Share) -> Option<Used> {
    let floor = || (s.cpu_threads_measured > 0.0).then_some((s.cpu_threads_measured, false));
    let (n, all) = s.cpu_threads.map(|n| (n, true)).or_else(floor)?;
    // Nothing runs: a measured zero.
    let said = if n > 0.0 { fmt::threads(n) } else { "0".into() };
    Some((said, all))
}

fn memory_share(s: &fastgate_status::Share) -> Option<Used> {
    let floor = || (s.memory_measured > 0).then_some((s.memory_measured, false));
    let (n, all) = s.memory.map(|n| (n, true)).or_else(floor)?;
    let said = if n > 0 { fmt::gib(n) } else { "0".into() };
    Some((said, all))
}

/// fastgate's part of the number above.
fn own(
    cx: &Cx<'_>,
    room: usize,
    used: fn(&fastgate_status::Share) -> Option<Used>,
) -> Span<'static> {
    let text = match cx.share() {
        Err(Gap::Reading) => "fastgate reading…".into(),
        Err(_) => "fastgate unknown".into(),
        Ok(share) => match used(share) {
            None => "fastgate unknown".into(),
            Some((n, true)) => format!("fastgate {n}"),
            Some((n, false)) => {
                let plus = n.replacen(' ', "+ ", 1);
                let plus = if plus == n { format!("{n}+") } else { plus };
                fitting(
                    &[format!("fastgate at least {n}"), format!("fastgate {plus}")],
                    room,
                )
            }
        },
    };
    cx.theme.span(Role::Dim, text)
}

/// What everything writes each second to the disks that hold fastgate's home. `None` from a
/// single reading.
pub(super) fn disk_rate(cx: &Cx<'_>) -> Result<Option<u64>, Gap> {
    let disks = cx.disks()?;
    let home = disks_of(disks, "home").unwrap_or_default();
    let rates = disks.disks.iter().filter(|d| home.contains(&d.name));
    let rates: Vec<Option<u64>> = rates.map(|d| d.write_rate).collect();
    if rates.is_empty() {
        return Err(Gap::Unknown(
            "which disk fastgate's home is on could not be read".into(),
        ));
    }
    Ok(rates.into_iter().sum::<Option<u64>>())
}

fn writing(cx: &Cx<'_>, rate: Result<Option<u64>, Gap>, room: usize) -> Words {
    let t = cx.theme;
    let (value, context) = match rate {
        Err(missing) => (gap(t, &missing), String::new()),
        Ok(None) => (
            t.span(Role::Dim, fmt::UNKNOWN),
            "needs two readings".to_owned(),
        ),
        Ok(Some(rate)) => {
            let mut abilities = cx.doc.capabilities.iter();
            let said = match abilities
                .find(|c| c.name == "io-accounting")
                .map(|c| c.state)
            {
                Some(Switch::Off) => fitting(
                    &["fastgate's part: off in Setup", "fastgate: off in Setup"],
                    room,
                ),
                Some(Switch::Unknown) => "fastgate's part unknown".into(),
                _ => "all programs together".into(),
            };
            (Span::raw(format!("{}/s", fmt::disk(rate))), said)
        }
    };
    ("Writing to disk", value, t.span(Role::Dim, context))
}
