//! The key numbers of the page. Each context line is the one thing that most needs to be said of
//! its number: what is wrong when something is, else what comes next.

use super::live::{self, Left, Starts};
use super::say;
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::runs::outcome;
use crate::pages::Tile;
use crate::say::fitting;
use crate::theme::{Role, Theme};
use crate::widgets::gap;
use fastgate_status::outcome::{FAILED, INTERRUPTED, NOT_RUN, PASSED};
use fastgate_status::{Running, Waiting};
use ratatui::text::{Line, Span};

type Words = (&'static str, Span<'static>, Line<'static>);

pub(super) fn all(
    cx: &Cx<'_>,
    runs: &[&Running],
    waits: &[&Waiting],
    missing: Option<&Gap>,
) -> Vec<Tile> {
    let room = cx.tile_room(4);
    let words = [
        running(cx, runs, missing, room),
        waiting(cx, waits, missing, room),
        today(cx, room),
        saved(cx, room),
    ];
    let heads: Vec<_> = words.iter().map(|w| (w.0, 0)).collect();
    let told = words.into_iter().map(|(_, v, c)| (v.into(), c));
    Tile::row(&heads, told)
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
                let texts = [
                    format!("! {n} {long}"),
                    format!("! {n} {short}"),
                    format!("! {n}"),
                ];
                let text = fitting(&texts, room);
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
                () if over > 0 => alarm(over, "over its time", "over"),
                () if runs.is_empty() => Span::default(),
                // The rows say which ones have no usual time.
                () if unknown == runs.len() => Span::default(),
                () if unknown > 0 => t.span(Role::Dim, format!("{} on time", runs.len() - unknown)),
                () if runs.len() == 1 => t.span(Role::Dim, "on time"),
                () => t.span(Role::Dim, "all on time"),
            }
        },
    );
    ("Running", runs_of(t, runs.len(), missing), context.into())
}

fn waiting(cx: &Cx<'_>, waits: &[&Waiting], missing: Option<&Gap>, room: usize) -> Words {
    let t = cx.theme;
    let value = runs_of(t, waits.len(), missing);
    let three = |texts: [String; 3]| fitting(&texts, room);
    let context = match (cx.queue(), waits.first()) {
        (Ok(q), _) if q.memory_start_block.is_some() => {
            let texts = ["! nothing can start", "! none can start", "! no starts"];
            t.span(Role::Warn, three(texts.map(str::to_owned)))
        }
        (Ok(q), Some(first)) => {
            let gone = live::gone(q, cx.now_ms);
            let text = match live::starts(first, gone) {
                Starts::Now => "next starts now".into(),
                Starts::Soon => three([
                    "next at any moment".into(),
                    "next any moment".into(),
                    "any moment".into(),
                ]),
                Starts::In(ms) => {
                    let ms = say::about(ms);
                    three([
                        format!("earliest start {ms}"),
                        format!("earliest {ms}"),
                        format!("in {ms}"),
                    ])
                }
                // The row says that nobody knows when, and its detail says why.
                Starts::Unknown => {
                    let waited = say::rough(first.waited_ms.saturating_add(gone));
                    three([
                        format!("first waits {waited}"),
                        format!("waits {waited}"),
                        waited,
                    ])
                }
            };
            t.span(Role::Dim, text)
        }
        _ => Span::default(),
    };
    ("Waiting", value, context.into())
}

/// The runs that ended today, and how they ended.
fn today(cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let days = match cx.commands() {
        Ok(c) => c.days.iter().filter(|d| d.age == 0 && cx.shows(&d.project)),
        Err(missing) => return ("Today", gap(t, &missing), Line::default()),
    };
    let mut ends = [0u64; 4];
    for day in days {
        let counts = [day.passed, day.failed, day.not_run, day.interrupted];
        for (sum, n) in ends.iter_mut().zip(counts) {
            *sum += u64::from(n);
        }
    }
    let all: u64 = ends.iter().sum();
    if all == 0 {
        return (
            "Today",
            Span::raw("none"),
            Line::from(t.span(Role::Dim, "no run ended yet")),
        );
    }
    let signs = [PASSED, FAILED, NOT_RUN, INTERRUPTED].map(outcome);
    let mut context = Line::default();
    for ((sign, _, role), n) in signs.iter().zip(ends).filter(|(_, n)| *n > 0) {
        if !context.spans.is_empty() {
            context.push_span(Span::raw("  "));
        }
        context.push_span(t.span(*role, format!("{sign} {}", fmt::number(n))));
    }
    if context.width() > room {
        context = Line::from(t.span(Role::Dim, format!("{} passed", fmt::number(ends[0]))));
    }
    let value = Span::raw(fmt::count(all, "run", "runs"));
    ("Today", value, context)
}

/// The time that passes kept from before saved today, and how many there were.
fn saved(cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let days = match cx.commands() {
        Ok(c) => c
            .targets
            .iter()
            .filter(|d| d.age == 0 && cx.shows(&d.project)),
        Err(missing) => return ("Saved today", gap(t, &missing), Line::default()),
    };
    let (mut reused, mut ms, mut unknown) = (0u64, 0u64, 0u64);
    for day in days {
        reused += day.reused;
        ms += day.saved_ms;
        unknown += day.saved_unknown;
    }
    if reused == 0 {
        let none = Line::from(t.span(Role::Dim, "nothing was reused"));
        return ("Saved today", Span::raw("none"), none);
    }
    let plus = if unknown > 0 { "+" } else { "" };
    let value = Span::raw(format!("{}{plus}", fmt::took(ms)));
    let passes = fmt::count(reused, "pass", "passes");
    let texts = [
        format!("by {passes} reused"),
        format!("{passes} reused"),
        format!("{reused} reused"),
    ];
    let context = fitting(&texts, room);
    ("Saved today", value, Line::from(t.span(Role::Dim, context)))
}
