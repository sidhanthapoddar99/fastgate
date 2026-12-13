//! The key numbers of the page.

use super::Setup;
use super::setting;
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::pages::Tile;
use crate::theme::Role;
use crate::widgets::{dash, gap};
use fastgate_status::Switch;
use ratatui::text::Span;
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub(super) fn all(setup: &Setup, cx: &Cx<'_>) -> Vec<Tile> {
    let widths: [u16; 4] = if cx.width == Width::Compact {
        [21, 24, 17, 18]
    } else {
        [31, 28, 30, 29]
    };
    let words = [
        version(cx),
        abilities(setup, cx),
        settings(setup, cx),
        machines(cx),
    ];
    let heads: Vec<_> = words.iter().map(|w| w.0).zip(widths).collect();
    let told = words.into_iter().map(|(_, v, c)| (v.into(), c.into()));
    Tile::row(&heads, told)
}

type Words = (&'static str, Span<'static>, Span<'static>);

fn version(cx: &Cx<'_>) -> Words {
    let t = cx.theme;
    let context = match others(cx) {
        Err(Gap::Reading) => gap(t, &Gap::Reading),
        Err(_) => t.span(Role::Dim, "older ones unknown"),
        Ok((0, 0)) => Span::default(),
        // The newer one knows more than this view does, so it is said first.
        Ok((_, newer @ 1..)) => t.span(Role::Warn, ran(cx, newer, "newer", "! ")),
        Ok((older, _)) => t.span(Role::Dim, ran(cx, older, "older", "")),
    };
    ("Version", Span::raw(cx.doc.fastgate.clone()), context)
}

fn ran(cx: &Cx<'_>, n: usize, what: &str, sign: &str) -> String {
    let (ones, week) = match (n, cx.width) {
        (_, Width::Compact) => ("", "this week"),
        (1, _) => (" one", "ran this week"),
        _ => (" ones", "ran this week"),
    };
    let room = if cx.width == Width::Compact { 19 } else { 27 };
    fmt::fit(&format!("{sign}{n} {what}{ones} {week}"), room)
}

/// How many older and newer versions ran in the last 7 days.
fn others(cx: &Cx<'_>) -> Result<(usize, usize), Gap> {
    let mine = numbers(&cx.doc.fastgate);
    let lately = |ms: i64| cx.facts.time.age(ms).is_some_and(|age| age < 7);
    let runs = cx.commands()?.runs.iter().filter(|r| lately(r.started_ms));
    let versions: BTreeSet<Vec<u64>> = runs.filter_map(|r| numbers(&r.fastgate)).collect();
    let count = |side: Ordering| {
        let than = |v: &&Vec<u64>| {
            mine.as_ref()
                .is_some_and(|mine| v.as_slice().cmp(mine) == side)
        };
        versions.iter().filter(than).count()
    };
    Ok((count(Ordering::Less), count(Ordering::Greater)))
}

/// `0.1.230` by its numbers, because as text `0.1.9` is after `0.1.230`.
fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|n| n.parse().ok()).collect()
}

fn abilities(setup: &Setup, cx: &Cx<'_>) -> Words {
    let t = cx.theme;
    let count = |state: Switch| setup.abilities.iter().filter(|a| a.state == state).count();
    let (on, off, unknown) = (
        count(Switch::On),
        count(Switch::Off),
        count(Switch::Unknown),
    );
    let value = match on + off {
        0 if unknown > 0 => t.span(Role::Dim, fmt::UNKNOWN),
        0 => dash(t),
        known => Span::raw(format!("{on} of {known} on")),
    };
    let can = |a: &&super::Ability| a.state == Switch::Off && a.enable.is_some();
    let context = match setup.abilities.iter().filter(can).count() {
        0 if off > 0 => t.span(Role::Dim, format!("{off} cannot work here")),
        0 if unknown > 0 && on + off > 0 => t.span(Role::Dim, format!("{unknown} unknown")),
        0 if unknown > 0 => t.span(Role::Dim, "none could be checked"),
        0 => Span::default(),
        n => t.span(Role::Warn, format!("! {n} can be turned on")),
    };
    ("Abilities", value, context)
}

fn settings(setup: &Setup, cx: &Cx<'_>) -> Words {
    let t = cx.theme;
    let (value, context) = match cx.config() {
        Err(Gap::Nothing(_)) => (dash(t), t.span(Role::Dim, "no file here")),
        Err(missing) => (gap(t, &missing), Span::default()),
        Ok(config) => {
            let changed = setup
                .settings
                .iter()
                .filter(|r| setting::changed(r))
                .count() as u64;
            let context = match (config.warnings.len() as u64, cx.width) {
                (0, Width::Compact) => {
                    t.span(Role::Dim, format!("{} changed", fmt::number(changed)))
                }
                (0, _) => t.span(
                    Role::Dim,
                    format!("{} changed from default", fmt::number(changed)),
                ),
                (n, _) => t.span(
                    Role::Warn,
                    format!("! {}", fmt::count(n, "warning", "warnings")),
                ),
            };
            (Span::raw(fmt::number(setup.settings.len() as u64)), context)
        }
    };
    ("Settings", value, context)
}

fn machines(cx: &Cx<'_>) -> Words {
    let t = cx.theme;
    let (value, context) = match cx.doc.remote.hosts.len() {
        0 if cx.width == Width::Compact => (Span::raw("none"), "runs stay here"),
        0 => (Span::raw("none"), "runs stay on this one"),
        n => (Span::raw(n.to_string()), "can take runs"),
    };
    let label = if cx.width == Width::Compact {
        "Machines"
    } else {
        "Other machines"
    };
    (label, value, t.span(Role::Dim, context))
}
