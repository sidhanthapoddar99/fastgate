//! The box "Written and saved": how much fastgate's checks wrote in all, how much of it to the SSD
//! and to RAM, and how much caching kept off the SSD. Of an open project, also day by day.

use super::columns;
use super::rows::place;
use crate::cx::Cx;
use crate::fmt;
use crate::model::totals::{Range, Window, covered, days, grouped, total};
use crate::pages::{Detail, Room, Side};
use crate::theme::Role;
use crate::widgets::panel::EDGES;
use crate::widgets::{filled, wrapped};
use fastgate_base::written::Written;
use fastgate_status::Commands;
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The three parts of a bar. Each has a sign of its own, so they differ without colour too.
const PARTS: [(&str, &str, Role); 3] = [
    ("━", "SSD", Role::Measure),
    ("▒", "RAM", Role::Text),
    ("░", "reuse", Role::Dim),
];
/// The cells between two columns.
const APART: u16 = 2;
/// The line on the builds takes at most so many rows.
const BUILDS: usize = 2;

/// Some days with what was written in them.
type Named = (String, Written);

pub(super) struct Saved {
    /// Each of the last days of an open project, today first.
    days: Vec<Named>,
    /// Today, the last 7 days, and a longer range when that is in view.
    ranges: Vec<Named>,
    builds: Option<String>,
    recipes: Option<String>,
}

impl Saved {
    /// `None` when no check ran and no pass was reused in these days.
    pub(super) fn of(cx: &Cx<'_>) -> Option<Self> {
        let c = cx.commands().ok()?;
        let project = cx.scope.project();
        let longest = place(cx.range()).max(place(Range::Week));
        let ranges: Vec<Named> = columns::ranges(cx)
            .into_iter()
            .filter(|range| place(*range) <= longest)
            .map(|range| {
                let all = total(days(c, project, range.window()));
                (columns::head(cx, range), all.bytes)
            })
            .collect();
        let recipes = recipe_line(c, project);
        if recipes.is_none() && ranges.iter().all(|(_, bytes)| bytes.is_empty()) {
            return None;
        }
        Some(Self {
            days: match cx.scope.opened() {
                true => each_day(cx, c, project),
                false => Vec::new(),
            },
            ranges,
            builds: builds(c, project),
            recipes,
        })
    }

    /// The rows of the box with every day and without, its edges included.
    pub(super) fn rows(&self, cx: &Cx<'_>) -> [u16; 2] {
        let said = self.builds(cx, cx.wide).len();
        let rows = |days: bool| (1 + self.table(days).count() + said) as u16 + EDGES;
        [rows(true), rows(false)]
    }

    pub(super) fn told(&self, cx: &Cx<'_>, room: Room) -> Detail {
        let rows = usize::from(room.rows);
        let days = usize::from(self.rows(cx)[0] - EDGES) <= rows;
        let cells = Cells::of(room.width);
        let mut lines = vec![cells.head(cx)];
        lines.extend(self.table(days).map(|named| cells.row(cx, named)));
        lines.extend(self.builds(cx, room.width));
        lines.truncate(rows);
        Detail::titled(cx, "Written and saved", "", lines)
    }

    /// The days in place of today's line, and the ranges under them.
    fn table(&self, days: bool) -> impl Iterator<Item = &Named> {
        let days = days && !self.days.is_empty();
        let (days, ranges) = match days {
            true => (&self.days[..], &self.ranges[1..]),
            false => (&[][..], &self.ranges[..]),
        };
        days.iter().chain(ranges)
    }

    fn builds(&self, cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
        let text = self.builds.as_deref().unwrap_or_default();
        let mut lines = wrapped(cx.theme, Role::Text, text, width);
        if lines.len() > BUILDS {
            lines.truncate(BUILDS);
            let room = usize::from(width).saturating_sub(1);
            let last = &mut lines[BUILDS - 1];
            let text = fmt::fit(&crate::widgets::plain(&last.spans), room);
            let more = if text.ends_with('…') { "" } else { "…" };
            *last = Line::from(cx.theme.span(Role::Text, text + more));
        }
        if let Some(recipes) = &self.recipes {
            lines.extend(wrapped(cx.theme, Role::Text, recipes, width));
        }
        lines
    }
}

fn recipe_line(c: &Commands, project: Option<&str>) -> Option<String> {
    let week = Range::Week.window();
    let mut ram = 0;
    let mut disk = 0;
    let mut bytes = 0u64;
    let mut unknown = 0;
    for day in &c.recipe_cache {
        if week.holds(day.age) && project.is_none_or(|name| name == day.project) {
            ram += day.in_ram;
            disk += day.on_disk;
            bytes = bytes.saturating_add(day.ram_bytes);
            unknown += day.unknown;
        }
    }
    if ram + disk == 0 {
        return None;
    }
    let wrote = if ram == 0 {
        String::new()
    } else if unknown == ram {
        " · RAM writes unknown".to_owned()
    } else {
        let mark = if unknown == 0 { "" } else { "+" };
        format!(" · {}{mark} written to RAM", fmt::disk(bytes))
    };
    Some(format!(
        "Recipe steps in 7 days: {} in RAM, {} on disk{wrote}",
        fmt::number(ram),
        fmt::number(disk)
    ))
}

/// The days since fastgate began to count, at most the last 7.
fn each_day(cx: &Cx<'_>, c: &Commands, project: Option<&str>) -> Vec<Named> {
    let (week, time) = (Range::Week.window(), &cx.facts.time);
    let by = grouped(days(c, project, week), |day| day.age);
    let held = covered(c, time, Window { from: 0, ..week });
    let named = |age| {
        let name = match age {
            0 => "Today".into(),
            _ => (time.weekday(age)).map_or_else(|| format!("-{age}d"), str::to_owned),
        };
        (name, by.get(&age).map(|t| t.bytes).unwrap_or_default())
    };
    (0..held).map(named).collect()
}

/// `Rust builds in 7 days: 63 in RAM, 49 not: ram.budget is full (30), no RAM cache limit is set (19)`.
/// `None` without a Cargo build.
fn builds(c: &Commands, project: Option<&str>) -> Option<String> {
    let mut by: BTreeMap<Option<&str>, u64> = BTreeMap::new();
    let here = |id: &str| project.is_none_or(|project| project == id);
    let week = Range::Week.window();
    for day in &c.builds {
        if week.holds(day.age) && here(&day.project) {
            *by.entry(day.ram_skipped.as_deref()).or_default() += day.builds;
        }
    }
    let in_ram = by.remove(&None).unwrap_or(0);
    let mut kept_out: Vec<(&str, u64)> = by
        .into_iter()
        .filter_map(|(why, n)| Some((why?, n)))
        .collect();
    kept_out.sort_by_key(|(_, n)| Reverse(*n));
    let not: u64 = kept_out.iter().map(|(_, n)| n).sum();
    if in_ram + not == 0 {
        return None;
    }
    let [in_ram, all_not] = [in_ram, not].map(fmt::number);
    let why: Vec<String> = kept_out
        .iter()
        .map(|(why, n)| format!("{why} ({})", fmt::number(*n)))
        .collect();
    let why = match why.is_empty() {
        true => String::new(),
        false => format!(": {}", why.join(", ")),
    };
    Some(format!(
        "Rust builds in 7 days: {in_ram} in RAM, {all_not} not{why}"
    ))
}

/// The columns of a room: the numbers first, then how much caching kept off the SSD, then a bar.
struct Cells {
    saved: bool,
    bar: u16,
}

/// The cells of a name, and of each number with its head: one that can be an estimate which also
/// lacks some checks has the most.
const NAME: u16 = 7;
const HEADS: [(&str, u16); 6] = [
    ("Written", 9),
    ("SSD", 9),
    ("RAM", 9),
    ("Reused", 10),
    (SAVED, 10),
    ("Cached", 7),
];
const SAVED: &str = "Saved";

impl Cells {
    fn of(width: u16) -> Self {
        let numbers = |saved: bool| {
            let there = HEADS.iter().filter(|(head, _)| saved || *head != SAVED);
            NAME + there.map(|(_, cells)| APART + cells).sum::<u16>()
        };
        let saved = numbers(true) <= width;
        let bar = width.saturating_sub(numbers(true) + APART);
        Self {
            saved,
            // Its head says what its parts are, and a bar without that says nothing.
            bar: if legend(bar).is_some() { bar } else { 0 },
        }
    }

    fn line(
        &self,
        cx: &Cx<'_>,
        name: Span<'static>,
        numbers: [(String, Role); 6],
        bar: Vec<Span<'static>>,
    ) -> Line<'static> {
        let mut line = filled(Line::from(name), NAME, Side::Left);
        for ((head, width), (text, role)) in HEADS.into_iter().zip(numbers) {
            if head == SAVED && !self.saved {
                continue;
            }
            line.push_span(Span::raw(" ".repeat(APART.into())));
            let text = Line::from(cx.theme.span(role, text));
            line.spans.extend(filled(text, width, Side::Right).spans);
        }
        if self.bar > 0 {
            line.push_span(Span::raw(" ".repeat(APART.into())));
            line.spans.extend(bar);
        }
        line
    }

    fn head(&self, cx: &Cx<'_>) -> Line<'static> {
        let legend = legend(self.bar).into_iter().flatten().zip(PARTS);
        let legend = legend.map(|(part, (.., role))| cx.theme.span(role, part));
        let heads = HEADS.map(|(head, _)| (head.to_uppercase(), Role::Dim));
        self.line(cx, Span::raw(""), heads, legend.collect())
    }

    fn row(&self, cx: &Cx<'_>, (name, bytes): &Named) -> Line<'static> {
        let shown = bytes.shown(fmt::disk);
        let numbers = [
            shown.written,
            shown.ssd,
            shown.ram,
            shown.reused,
            shown.off_ssd,
            shown.cached,
        ];
        let numbers = numbers.map(|text| {
            let dim = text == fmt::UNKNOWN || text == "—";
            (text, if dim { Role::Dim } else { Role::Text })
        });
        let name = Span::raw(name.clone());
        self.line(cx, name, numbers, bar(cx, bytes, self.bar))
    }
}

/// `━ SSD ▒ RAM ░ reuse` in its three parts, or closer together. `None` without room for that.
fn legend(cells: u16) -> Option<[String; 3]> {
    let parts = |between: &str| {
        let [ssd, ram, reuse] = PARTS.map(|(sign, word, _)| format!("{sign}{between}{word}"));
        [ssd, format!(" {ram} "), reuse]
    };
    let fits = |parts: &[String; 3]| fmt::cells(&parts.concat()) <= usize::from(cells);
    [" ", ""].into_iter().map(parts).find(fits)
}

/// How the bytes of a line divide, over the whole bar. Empty where a part is not known or nothing
/// was written.
fn bar(cx: &Cx<'_>, bytes: &Written, cells: u16) -> Vec<Span<'static>> {
    let parts = [bytes.ssd, bytes.ram, bytes.reused];
    let all: u64 = parts.iter().map(|part| part.known).sum();
    if all == 0 || parts.iter().any(|part| part.unknown()) {
        return Vec::new();
    }
    let (mut sum, mut from) = (0, 0);
    let spans = parts.iter().zip(PARTS).map(|(part, (sign, _, role))| {
        sum += part.known;
        let to = (sum as f64 / all as f64 * f64::from(cells)).round() as usize;
        let long = to - from;
        from = to;
        cx.theme.span(role, sign.repeat(long))
    });
    spans.collect()
}
