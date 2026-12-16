//! The key numbers of the page.

use super::Setup;
use super::setting;
use crate::cx::{Cx, Gap};
use crate::pages::Tile;
use crate::theme::Role;
use crate::widgets::{dash, gap};
use crate::{fmt, say};
use fastgate_status::Switch;
use ratatui::text::Span;
use std::cmp::Ordering;
use std::collections::BTreeSet;

const WIDE: [u16; 4] = [31, 28, 30, 29];
const SMALL: [u16; 4] = [21, 24, 17, 18];

/// The tiles at the widest widths the row holds, else each as wide as its fewest words, else
/// an even share of the row; the words of each are those that fit its width.
pub(super) fn all(setup: &Setup, cx: &Cx<'_>) -> Vec<Tile> {
    // The pages of settings count only their own; the machine's numbers are on Setup.
    if setup.shelf != super::Shelf::Machine {
        let width = WIDE[2];
        let (head, value, context) = settings(setup, cx, usize::from(width - 2));
        return Tile::row(&[(head, width)], [(value.into(), context.into())]);
    }
    let tell = |widths: [u16; 4]| {
        let room = |at: usize| usize::from(widths[at].saturating_sub(2));
        [
            version(cx, room(0)),
            abilities(setup, cx, room(1)),
            settings(setup, cx, room(2)),
            machines(cx, widths == WIDE, room(3)),
        ]
    };
    // The narrowest width at which each tile's words are whole.
    let whole = |at: usize, width: u16| {
        let (_, value, context) = &tell([width; 4])[at];
        let cut = |s: &Span<'_>| s.content.contains('…') || s.width() + 2 > usize::from(width);
        !cut(value) && !cut(context)
    };
    let fewest: [u16; 4] = std::array::from_fn(|at| (4..40).find(|w| whole(at, *w)).unwrap_or(40));
    let widths = match () {
        () if cx.tiles_hold(&WIDE) => WIDE,
        () if cx.tiles_hold(&SMALL) => SMALL,
        () if cx.tiles_hold(&fewest) => fewest,
        () => [u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 2; 4],
    };
    let words = tell(widths);
    let heads: Vec<_> = words.iter().map(|w| w.0).zip(widths).collect();
    let told = words.into_iter().map(|(_, v, c)| (v.into(), c.into()));
    Tile::row(&heads, told)
}

type Words = (&'static str, Span<'static>, Span<'static>);

fn version(cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let context = match others(cx) {
        Err(Gap::Reading) => gap(t, &Gap::Reading),
        Err(_) => t.span(
            Role::Dim,
            crate::say::fitting(&["older ones unknown", "others unknown", "unknown"], room),
        ),
        Ok((0, 0)) => Span::default(),
        // The newer one knows more than this view does, so it is said first.
        Ok((_, newer @ 1..)) => t.span(Role::Warn, ran(newer, "newer", "! ", room)),
        Ok((older, _)) => t.span(Role::Dim, ran(older, "older", "", room)),
    };
    ("Version", Span::raw(cx.doc.fastgate.clone()), context)
}

/// `1 older one ran this week`, in as many words as fit.
fn ran(n: usize, what: &str, sign: &str, room: usize) -> String {
    let ones = if n == 1 { "one" } else { "ones" };
    let texts = [
        format!("{sign}{n} {what} {ones} ran this week"),
        format!("{sign}{n} {what} this week"),
        format!("{sign}{n} {what}"),
    ];
    say::fitting(&texts, room)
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

fn abilities(setup: &Setup, cx: &Cx<'_>, room: usize) -> Words {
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
        0 if off > 0 => {
            let texts = [
                format!("{off} cannot work here"),
                format!("{off} cannot work"),
            ];
            t.span(Role::Dim, say::fitting(&texts, room))
        }
        0 if unknown > 0 && on + off > 0 => t.span(Role::Dim, format!("{unknown} unknown")),
        0 if unknown > 0 => t.span(Role::Dim, "none could be checked"),
        0 => Span::default(),
        n => {
            let texts = [
                format!("! {n} can be turned on"),
                format!("! {n} can be on"),
            ];
            t.span(Role::Warn, say::fitting(&texts, room))
        }
    };
    ("Abilities", value, context)
}

fn settings(setup: &Setup, cx: &Cx<'_>, room: usize) -> Words {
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
            let changed = fmt::number(changed);
            let context = match config.warnings.len() as u64 {
                0 => {
                    let texts = [
                        format!("{changed} changed from default"),
                        format!("{changed} changed"),
                    ];
                    t.span(Role::Dim, say::fitting(&texts, room))
                }
                n => t.span(
                    Role::Warn,
                    format!("! {}", fmt::count(n, "warning", "warnings")),
                ),
            };
            (Span::raw(fmt::number(setup.settings.len() as u64)), context)
        }
    };
    ("Settings", value, context)
}

fn machines(cx: &Cx<'_>, wide: bool, room: usize) -> Words {
    let t = cx.theme;
    let (value, context) = match cx.doc.remote.hosts.len() {
        0 => (
            Span::raw("none"),
            say::fitting(&["runs stay on this one", "runs stay here"], room),
        ),
        n => (Span::raw(n.to_string()), "can take runs".into()),
    };
    let label = if wide { "Other machines" } else { "Machines" };
    (label, value, t.span(Role::Dim, context))
}
