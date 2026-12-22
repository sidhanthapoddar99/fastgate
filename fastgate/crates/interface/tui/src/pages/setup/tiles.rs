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
    // The other pages say the file they write and count their own; the machine's numbers are
    // on Global.
    if setup.shelf != super::Shelf::Machine {
        let widths = [44, WIDE[2]];
        let words = [
            file(setup, cx, usize::from(widths[0] - 2)),
            settings(setup, cx, usize::from(widths[1] - 2)),
        ];
        let heads: Vec<_> = words.iter().map(|w| w.0).zip(widths).collect();
        return Tile::row(
            &heads,
            words.into_iter().map(|(_, v, c)| (v.into(), c.into())),
        );
    }
    let others = others(cx);
    let tell = |at: usize, widths: [u16; 4]| {
        let room = usize::from(widths[at].saturating_sub(2));
        match at {
            0 => version(cx, &others, room),
            1 => abilities(setup, cx, room),
            2 => settings(setup, cx, room),
            _ => machines(cx, widths == WIDE, room),
        }
    };
    let widths = match () {
        () if cx.tiles_hold(&WIDE) => WIDE,
        () if cx.tiles_hold(&SMALL) => SMALL,
        () => {
            // The narrowest width at which each tile's words are whole.
            let whole = |at: usize, width: u16| {
                let (_, value, context) = tell(at, [width; 4]);
                let cut =
                    |s: &Span<'_>| s.content.contains('…') || s.width() + 2 > usize::from(width);
                !cut(&value) && !cut(&context)
            };
            let fewest = |at| (4..40).find(|w| whole(at, *w)).unwrap_or(40);
            let fewest: [u16; 4] = std::array::from_fn(fewest);
            match cx.tiles_hold(&fewest) {
                true => fewest,
                false => [u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 2; 4],
            }
        }
    };
    let words: [Words; 4] = std::array::from_fn(|at| tell(at, widths));
    let heads: Vec<_> = words.iter().map(|w| w.0).zip(widths).collect();
    let told = words.into_iter().map(|(_, v, c)| (v.into(), c.into()));
    Tile::row(&heads, told)
}

type Words = (&'static str, Span<'static>, Span<'static>);

/// `others`: how many older and newer versions ran.
fn version(cx: &Cx<'_>, others: &Result<(usize, usize), Gap>, room: usize) -> Words {
    let t = cx.theme;
    let context = match *others {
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
        0 if unknown > 0 => t.span(Role::Dim, "unknown"),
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

/// How many of the page's settings someone set: in this page's file, or anywhere for the page
/// that only shows.
fn settings(setup: &Setup, cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    if let Some(said) = &setup.said {
        let value = match said {
            super::Said::Reading => gap(t, &Gap::Reading),
            _ => dash(t),
        };
        return ("Settings", value, Span::default());
    }
    let set = |e: &&crate::catalogue::Entry| match setup.shelf.layer() {
        Some(layer) => e.at(layer).is_some(),
        None => setting::is_set(e),
    };
    let set = setup.entries.iter().filter(set).count() as u64;
    let context = match setup.problems.len() as u64 {
        0 => {
            let all = fmt::number(setup.entries.len() as u64);
            t.span(
                Role::Dim,
                say::fitting(&[format!("of {all} it can set"), format!("of {all}")], room),
            )
        }
        n => t.span(
            Role::Warn,
            format!("! {}", fmt::count(n, "problem", "problems")),
        ),
    };
    let word = match setup.shelf.layer() {
        Some(_) => "set here",
        None => "set",
    };
    (
        "Settings",
        Span::raw(format!("{} {word}", fmt::number(set))),
        context,
    )
}

/// The file the page writes, and who reads it; the page that only shows says so.
fn file(setup: &Setup, cx: &Cx<'_>, room: usize) -> Words {
    let t = cx.theme;
    let Some(layer) = setup.shelf.layer() else {
        let value = Span::raw("view only");
        return (
            "Writes to",
            value,
            t.span(Role::Dim, "change one on its own page"),
        );
    };
    let Some(file) = setting::layer_file(cx, layer) else {
        return ("Writes to", dash(t), Span::default());
    };
    let path = setting::file(cx, setup.root.as_deref(), &file);
    let who = match layer {
        crate::catalogue::Layer::Global => "every project on this machine",
        crate::catalogue::Layer::Project => "everyone, through git",
        crate::catalogue::Layer::Local => "you alone; keep it out of git",
    };
    (
        "Writes to",
        Span::raw(say::tail(&path, room)),
        t.span(Role::Dim, say::tail(who, room)),
    )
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
