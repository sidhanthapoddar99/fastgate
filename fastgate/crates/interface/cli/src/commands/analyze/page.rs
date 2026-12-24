//! The text of an answer. Every line goes in through [`Page::line`], which takes out what would
//! write to the terminal, because names and messages come from test output and from other machines.

use fastgate_analytics::local_time;
use fastgate_analyze::{Bytes, Part, Sum, Time};
use fastgate_base::{format, plain};

/// The longest cell of a table.
const WIDEST: usize = 72;

#[derive(Debug, Default)]
pub(super) struct Page(String);

/// A column of a table: words stand at its left, numbers at its right.
#[derive(Debug, Clone, Copy)]
pub(super) enum Column {
    Words(&'static str),
    Number(&'static str),
}

impl Column {
    fn name(self) -> &'static str {
        match self {
            Self::Words(name) | Self::Number(name) => name,
        }
    }
}

impl Page {
    /// Adds one line, whatever the text holds.
    pub(super) fn line(&mut self, text: impl AsRef<str>) {
        self.0.push_str(clean(text.as_ref()).trim_end());
        self.0.push('\n');
    }

    /// Starts a part with an empty line before it.
    pub(super) fn part(&mut self, title: impl AsRef<str>) {
        self.line("");
        self.line(title);
    }

    /// A part that is a table. A table with no rows leaves its part out.
    pub(super) fn table(
        &mut self,
        title: impl AsRef<str>,
        columns: &[Column],
        rows: &[Vec<String>],
    ) {
        if rows.is_empty() {
            return;
        }
        self.part(title);
        let names = columns.iter().map(|column| column.name().to_owned());
        let rows: Vec<Vec<String>> = std::iter::once(names.collect())
            .chain(
                rows.iter()
                    .map(|row| row.iter().map(|cell| clip(&clean(cell))).collect()),
            )
            .collect();
        let width = |at: usize| rows.iter().map(|row| row[at].chars().count()).max();
        let widths: Vec<usize> = (0..columns.len()).filter_map(width).collect();
        for row in rows {
            let cells = row.iter().zip(columns).zip(&widths);
            let cells = cells.map(|((cell, column), width)| match column {
                Column::Words(_) => format!("{cell:<width$}"),
                Column::Number(_) => format!("{cell:>width$}"),
            });
            self.line(format!("  {}", cells.collect::<Vec<_>>().join("  ")));
        }
    }

    pub(super) fn into_text(self) -> String {
        self.0
    }
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    plain::line(text, &mut out);
    out
}

fn clip(cell: &str) -> String {
    match cell.char_indices().nth(WIDEST) {
        Some((end, _)) => format!("{}…", &cell[..end]),
        None => cell.to_owned(),
    }
}

/// What is known of a time, for a table that says beside it how much is not.
pub(super) fn known(sum: &Time) -> String {
    maybe(sum.total(), |time| format::duration(time.number()))
}

/// The same, or `unknown` when less than half of its parts are recorded.
pub(super) fn mostly(sum: &Time) -> String {
    maybe(sum.mostly(), |time| format::duration(time.number()))
}

/// A sum, with how many of its parts nobody measured.
pub(super) fn time(sum: &Time) -> String {
    told(sum, format::duration, |parts| parts.to_string())
}

/// The same for a sum over targets beside sums over runs, so it says what it counts.
pub(super) fn time_of_targets(sum: &Time) -> String {
    told(sum, format::duration, of_targets)
}

pub(super) fn written(sum: &Bytes) -> String {
    told(sum, format::bytes, |parts| parts.to_string())
}

pub(super) fn of_targets(n: u64) -> String {
    count(usize::try_from(n).unwrap_or(usize::MAX), "target")
}

fn told<T: Part>(
    sum: &Sum<T>,
    say: impl Fn(u64) -> String,
    parts: impl Fn(u64) -> String,
) -> String {
    let (recorded, unknown) = (sum.recorded(), sum.unknown());
    match sum.mostly().map(|sum| say(sum.number())) {
        Some(known) if unknown == 0 => known,
        Some(known) => format!("{known} ({} unknown)", parts(unknown)),
        None if recorded == 0 => "unknown".to_owned(),
        None => format!("unknown ({recorded} of {} recorded)", recorded + unknown),
    }
}

/// What `say` makes of a value, or that it is unknown.
pub(super) fn maybe<T>(value: Option<T>, say: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| "unknown".to_owned(), say)
}

pub(super) fn percent(share: f64) -> String {
    match share * 100.0 {
        small if small > 0.0 && small < 0.5 => "<1%".to_owned(),
        percent => format!("{percent:.0}%"),
    }
}

/// The local day and minute, `2026-12-19 14:32`.
pub(super) fn moment(ms: i64) -> String {
    let Ok(stamp) = local_time::stamp(ms) else {
        return "unknown".to_owned();
    };
    match (
        stamp.get(..4),
        stamp.get(4..6),
        stamp.get(6..8),
        stamp.get(9..11),
        stamp.get(11..13),
    ) {
        (Some(y), Some(mo), Some(d), Some(h), Some(mi)) => format!("{y}-{mo}-{d} {h}:{mi}"),
        _ => stamp,
    }
}

/// `1 run`, `2 runs`.
pub(super) fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}
