//! The machine at the foot of the side menu, in sight on every page: how busy its processor,
//! memory and disks are, each with a thin bar, and fastgate's part of it in fastgate's colour.

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::say::fitting;
use crate::theme::Role;
use crate::widgets::bar;
use crate::widgets::gap;
use fastgate_status::{Share, Switch};
use ratatui::text::{Line, Span};

/// One line at the foot of the menu, with what it says in words when the mouse rests on it.
pub(super) struct Shown {
    pub(super) line: Line<'static>,
    pub(super) clear: bool,
    pub(super) says: Option<String>,
}

impl Shown {
    pub(super) fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            says: None,
            clear: false,
        }
    }
}

/// The lines in `width` cells, the most important first. The short form has no bars and nothing
/// under them.
pub(super) fn lines(cx: &Cx<'_>, width: u16, tall: bool) -> Vec<Shown> {
    let t = cx.theme;
    let head = super::heading(t, "Machine");
    let mut lines = vec![Shown::plain(Line::from(head))];
    for (i, part) in [processor(cx, width), memory(cx, width), writing(cx, width)]
        .into_iter()
        .enumerate()
    {
        if i == 2
            && let Some(button) = clear_button(cx, width)
        {
            lines.push(button);
        } else if tall && i != 0 {
            lines.push(Shown::plain(Line::default()));
        }
        let says = Some(part.says);
        let mut of_part = vec![part.head];
        if let Some(bar) = part.bar.filter(|_| tall) {
            of_part.push(Line::from(bar));
        }
        if tall {
            of_part.extend(part.more);
        }
        let shown = of_part.into_iter().map(|line| Shown {
            line,
            clear: false,
            says: says.clone(),
        });
        lines.extend(shown);
    }
    lines
}

fn clear_button(cx: &Cx<'_>, width: u16) -> Option<Shown> {
    let cache = cx.machine().ok()?.ram_cache?;
    let bytes = cache.total.occupied_bytes;
    if bytes == 0 && cache.total.reserved_growth_bytes == 0 {
        return None;
    }
    let gib = bytes as f64 / f64::from(1u32 << 30);
    // Leave a space between the button and its value in a narrow menu.
    let value = if gib < 0.1 {
        "<.1".to_owned()
    } else if gib < 9.95 {
        format!("{gib:.1}")
    } else {
        format!("{gib:.0}")
    };
    let value = format!("{value}GiB");
    let label = if "Clear RAM cache ".len() + value.len() <= usize::from(width) {
        "Clear RAM cache"
    } else if "Clear RAM ".len() + value.len() <= usize::from(width) {
        "Clear RAM"
    } else {
        "Clear"
    };
    let style = cx.theme.style(Role::Accent).patch(cx.theme.bold());
    let gap = usize::from(width).saturating_sub(label.len());
    let line = Line::from(vec![
        Span::styled(label, style),
        Span::raw(format!("{value:>gap$}")),
    ]);
    Some(Shown {
        line,
        clear: true,
        says: Some(format!(
            "{}. Click to clear idle entries.",
            cache.describe()
        )),
    })
}

/// The most rows the tall form takes: the heading; the processor and the memory, each with its bar
/// and the line under it; the disk's writes; and a blank line between two of them.
pub(super) const TALL: u16 = 1 + 3 + 1 + 3 + 1 + 1;
/// The rows of the short form: the heading and a line for each number.
pub(super) const SHORT: u16 = 1 + 3;

/// One number: its name with the value at the right, its bar, the line under the bar, and all of
/// it in words.
struct Part {
    head: Line<'static>,
    bar: Option<Vec<Span<'static>>>,
    more: Vec<Line<'static>>,
    says: String,
}

fn head(cx: &Cx<'_>, name: &str, value: Span<'static>, width: u16) -> Line<'static> {
    let left = Line::from(cx.theme.span(Role::Dim, name.to_owned()));
    let mut value = Line::from(value);
    value.style = cx.theme.bold().patch(value.style);
    crate::widgets::ends(left, value, width)
}

/// fastgate's part, what is used and the whole, `22.5/26.3/32`, with fastgate's part alone in its
/// colour and the unit, if any, once at the end.
fn three(cx: &Cx<'_>, own: &Own, used: String, whole: String) -> Line<'static> {
    let t = cx.theme;
    let own = match &own.number {
        Some(n) => Span::styled(n.clone(), t.own()),
        None => t.span(Role::Dim, "?"),
    };
    Line::from(vec![own, Span::raw(format!("/{used}/{whole}"))])
}

/// A part that could not be read: why, under its name when they do not share a line.
fn missing(cx: &Cx<'_>, name: &str, width: u16) -> Part {
    let t = cx.theme;
    let gap_of = cx.machine().err().unwrap_or(Gap::Reading);
    let said = gap(t, &gap_of);
    let says = format!("{name}: {}", said.content);
    let (head, more) = match fmt::cells(name) + 2 + said.width() <= usize::from(width) {
        true => (head(cx, name, said, width), Vec::new()),
        false => (
            Line::from(t.span(Role::Dim, name.to_owned())),
            vec![Line::from(said)],
        ),
    };
    Part {
        head,
        bar: None,
        more,
        says,
    }
}

fn processor(cx: &Cx<'_>, width: u16) -> Part {
    let t = cx.theme;
    let own = own(cx, processor_share);
    let Ok(m) = cx.machine() else {
        return missing(cx, "Processor", width);
    };
    let Some(busy) = m.busy_threads else {
        return Part {
            head: head(cx, "Processor", t.span(Role::Dim, fmt::UNKNOWN), width),
            bar: None,
            more: Vec::new(),
            says: "Processor: how busy it is needs two readings.".into(),
        };
    };
    let threads = f64::from(m.threads.max(1));
    let share = busy / threads;
    let says = format!(
        "Processor: fastgate uses {}, {} of {} threads are busy.",
        own.words("threads"),
        fmt::threads(busy),
        m.threads
    );
    Part {
        head: head(
            cx,
            "Processor",
            Span::raw(format!("{:.0}%", share * 100.0)),
            width,
        ),
        bar: Some(split(cx, share, own.amount.map(|n| n / threads), width)),
        more: vec![three(cx, &own, fmt::threads(busy), m.threads.to_string())],
        says,
    }
}

fn memory(cx: &Cx<'_>, width: u16) -> Part {
    let own = own(cx, memory_share);
    let Ok(m) = cx.machine() else {
        return missing(cx, "Memory", width);
    };
    let used = m.memory_total.saturating_sub(m.memory_available);
    let whole = m.memory_total.max(1) as f64;
    let share = used as f64 / whole;
    let says = format!(
        "Memory: fastgate uses {}, {} are in use.",
        own.words(""),
        fmt::gib_of(used, m.memory_total)
    );
    // The unit once, at the end, where the three fit with it.
    let total = gib_number(m.memory_total as f64);
    let with_unit = three(cx, &own, gib_number(used as f64), format!("{total} GiB"));
    let line = match with_unit.width() <= usize::from(width) {
        true => with_unit,
        false => three(cx, &own, gib_number(used as f64), total),
    };
    Part {
        head: head(
            cx,
            "Memory",
            Span::raw(format!("{:.0}%", share * 100.0)),
            width,
        ),
        bar: Some(split(cx, share, own.amount.map(|n| n / whole), width)),
        more: vec![line],
        says,
    }
}

/// Bytes in GiB with one decimal and no unit: `20.2`.
fn gib_number(bytes: f64) -> String {
    format!("{:.1}", bytes / f64::from(1u32 << 30))
}

/// fastgate's part in its colour, then the rest of what is used, then the rail.
fn split(cx: &Cx<'_>, all: f64, own: Option<f64>, width: u16) -> Vec<Span<'static>> {
    let t = cx.theme;
    let own = own.unwrap_or(0.0).min(all);
    bar::parts(
        t,
        &[(own, t.own()), (all - own, t.style(Role::Measure))],
        width,
    )
}

/// What fastgate uses: the number as the panel writes it, whether that is all of it or a floor,
/// and the amount for its bar.
type Used = (String, bool, f64);

fn processor_share(s: &Share) -> Option<Used> {
    let floor = || (s.cpu_threads_measured > 0.0).then_some((s.cpu_threads_measured, false));
    let (n, all) = s.cpu_threads.map(|n| (n, true)).or_else(floor)?;
    // Nothing runs: a measured zero.
    let said = if n > 0.0 { fmt::threads(n) } else { "0".into() };
    Some((said, all, n))
}

fn memory_share(s: &Share) -> Option<Used> {
    let floor = || (s.memory_measured > 0).then_some((s.memory_measured, false));
    let (n, all) = s.memory.map(|n| (n, true)).or_else(floor)?;
    let said = if n > 0 {
        gib_number(n as f64)
    } else {
        "0".into()
    };
    Some((said, all, n as f64))
}

/// fastgate's part: its number, `22.5+` where it is a floor, and the amount for its bar. Without
/// a number, why.
struct Own {
    number: Option<String>,
    amount: Option<f64>,
    floor: bool,
    why: &'static str,
}

impl Own {
    /// In words, with `unit` after the number: `22.5 threads`, `at least 20.2 GiB`.
    fn words(&self, unit: &str) -> String {
        let unit = if unit.is_empty() { "GiB" } else { unit };
        match &self.number {
            None => self.why.to_owned(),
            Some(n) if self.floor => format!("at least {} {unit}", n.trim_end_matches('+')),
            Some(n) => format!("{n} {unit}"),
        }
    }
}

fn own(cx: &Cx<'_>, used: fn(&Share) -> Option<Used>) -> Own {
    let none = |why| Own {
        number: None,
        amount: None,
        floor: false,
        why,
    };
    match cx.share() {
        Err(Gap::Reading) => none("an amount still being read"),
        Err(_) => none("an amount that is unknown"),
        Ok(share) => match used(share) {
            None => none("an amount that is unknown"),
            Some((n, all, amount)) => Own {
                number: Some(if all { n } else { format!("{n}+") }),
                amount: Some(amount),
                floor: !all,
                why: "",
            },
        },
    }
}

/// Writing has no whole to be a part of, so it has no bar, and what it counts is said on hover.
fn writing(cx: &Cx<'_>, width: u16) -> Part {
    let t = cx.theme;
    let room = usize::from(width);
    let (value, context) = match cx.disk_rate() {
        Err(missing) => (gap(t, &missing), String::new()),
        Ok(None) => (
            t.span(Role::Dim, fmt::UNKNOWN),
            "it needs two readings".to_owned(),
        ),
        Ok(Some(rate)) => {
            let mut abilities = cx.doc.capabilities.iter();
            let state = abilities
                .find(|c| c.name == "io-accounting")
                .map(|c| c.state);
            let said = match state {
                Some(Switch::Off) => "all programs together; fastgate's part is off in Setup",
                Some(Switch::Unknown) => "all programs together; fastgate's part is unknown",
                _ => "all programs together",
            };
            (Span::raw(format!("{}/s", fmt::disk(rate))), said.to_owned())
        }
    };
    let says = match context.is_empty() {
        true => format!("Disk writes: {}.", value.content),
        false => format!("Disk writes: {}, {context}.", value.content),
    };
    let label = ["Writing to disk", "Disk writes", "Writes"];
    let label = fitting(&label, room.saturating_sub(value.width() + 1));
    Part {
        head: head(cx, &label, value, width),
        bar: None,
        more: Vec::new(),
        says,
    }
}
