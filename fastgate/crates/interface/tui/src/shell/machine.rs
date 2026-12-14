//! The machine at the foot of the side menu, in sight on every page: how busy its processor,
//! memory and disks are, each with a thin bar, and fastgate's part of it in fastgate's colour.

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::say::fitting;
use crate::theme::Role;
use crate::widgets::bar;
use crate::widgets::gap;
use fastgate_status::{Share, Switch};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The lines in `width` cells, the most important first: a short form in fewer than `TALL` rows.
pub(super) fn lines(cx: &Cx<'_>, width: u16, rows: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let head = Span::styled("MACHINE", t.style(Role::Dim).add_modifier(Modifier::BOLD));
    let mut lines = vec![Line::from(head)];
    let short = rows < TALL;
    for part in [processor(cx, width), memory(cx, width), writing(cx, width)] {
        if !short && lines.len() > 1 {
            lines.push(Line::default());
        }
        lines.push(part.head);
        if let Some(bar) = part.bar.filter(|_| !short) {
            lines.push(Line::from(bar));
        }
        if !short {
            lines.extend(part.more);
        }
    }
    lines
}

/// The rows of the long form.
pub(super) const TALL: u16 = 14;

/// One number: its name with the value at the right, its bar, and its lines under the bar.
struct Part {
    head: Line<'static>,
    bar: Option<Vec<Span<'static>>>,
    more: Vec<Line<'static>>,
}

fn head(cx: &Cx<'_>, name: &str, value: Span<'static>, width: u16) -> Line<'static> {
    let left = Line::from(cx.theme.span(Role::Dim, name.to_owned()));
    let mut value = Line::from(value);
    value.style = cx.theme.bold().patch(value.style);
    crate::widgets::ends(left, value, width)
}

fn processor(cx: &Cx<'_>, width: u16) -> Part {
    let t = cx.theme;
    let room = usize::from(width);
    let own = own(cx, room, processor_share);
    let Ok(m) = cx.machine() else {
        let missing = cx.machine().err().unwrap_or(Gap::Reading);
        let said = gap(t, &missing);
        // Where the name and why it is missing do not share a line, why goes under the name.
        let (head, more) = match fmt::cells("Processor") + 2 + said.width() <= room {
            true => (head(cx, "Processor", said, width), vec![own.0]),
            false => (
                Line::from(t.span(Role::Dim, "Processor")),
                vec![Line::from(said), own.0],
            ),
        };
        return Part {
            head,
            bar: None,
            more,
        };
    };
    let Some(busy) = m.busy_threads else {
        return Part {
            head: head(cx, "Processor", t.span(Role::Dim, fmt::UNKNOWN), width),
            bar: None,
            more: vec![Line::from(t.span(Role::Dim, "needs two readings")), own.0],
        };
    };
    let threads = f64::from(m.threads.max(1));
    let share = busy / threads;
    let of = fitting(
        &[
            format!("{} of {} threads", fmt::threads(busy), m.threads),
            format!("{} of {}", fmt::threads(busy), m.threads),
        ],
        room,
    );
    Part {
        head: head(
            cx,
            "Processor",
            Span::raw(format!("{:.0}%", share * 100.0)),
            width,
        ),
        bar: Some(split(cx, share, own.1.map(|n| n / threads), width)),
        more: vec![Line::raw(of), own.0],
    }
}

fn memory(cx: &Cx<'_>, width: u16) -> Part {
    let t = cx.theme;
    let room = usize::from(width);
    let own = own(cx, room, memory_share);
    let Ok(m) = cx.machine() else {
        let missing = cx.machine().err().unwrap_or(Gap::Reading);
        return Part {
            head: head(cx, "Memory", gap(t, &missing), width),
            bar: None,
            more: vec![own.0],
        };
    };
    let used = m.memory_total.saturating_sub(m.memory_available);
    let whole = m.memory_total.max(1) as f64;
    let share = used as f64 / whole;
    Part {
        head: head(
            cx,
            "Memory",
            Span::raw(format!("{:.0}%", share * 100.0)),
            width,
        ),
        bar: Some(split(cx, share, own.1.map(|n| n / whole), width)),
        more: vec![Line::raw(fmt::gib_of(used, m.memory_total)), own.0],
    }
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

/// What fastgate uses, and whether that is all of it or a floor.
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
    let said = if n > 0 { fmt::gib(n) } else { "0".into() };
    Some((said, all, n as f64))
}

/// fastgate's part of the number above, in words and as an amount for its bar.
fn own(cx: &Cx<'_>, room: usize, used: fn(&Share) -> Option<Used>) -> (Line<'static>, Option<f64>) {
    let t = cx.theme;
    let (text, amount) = match cx.share() {
        Err(Gap::Reading) => ("reading…".to_owned(), None),
        Err(_) => (fmt::UNKNOWN.to_owned(), None),
        Ok(share) => match used(share) {
            None => (fmt::UNKNOWN.to_owned(), None),
            Some((n, true, amount)) => (n, Some(amount)),
            Some((n, false, amount)) => {
                let plus = n.replacen(' ', "+ ", 1);
                let plus = if plus == n { format!("{n}+") } else { plus };
                let long = format!("at least {n}");
                (fitting(&[long, plus], room.saturating_sub(9)), Some(amount))
            }
        },
    };
    let line = Line::from(vec![
        t.span(Role::Accent, "fastgate "),
        t.span(Role::Text, text),
    ]);
    (line, amount)
}

/// Writing has no whole to be a part of, so it has no bar.
fn writing(cx: &Cx<'_>, width: u16) -> Part {
    let t = cx.theme;
    let room = usize::from(width);
    let (value, context) = match cx.disk_rate() {
        Err(missing) => (gap(t, &missing), String::new()),
        Ok(None) => (
            t.span(Role::Dim, fmt::UNKNOWN),
            "needs two readings".to_owned(),
        ),
        Ok(Some(rate)) => {
            let mut abilities = cx.doc.capabilities.iter();
            let state = abilities
                .find(|c| c.name == "io-accounting")
                .map(|c| c.state);
            let said = match state {
                Some(Switch::Off) => "fastgate's part: off in Setup".into(),
                Some(Switch::Unknown) => "fastgate's part unknown".into(),
                _ => "all programs together".into(),
            };
            (Span::raw(format!("{}/s", fmt::disk(rate))), said)
        }
    };
    // A narrow menu has the whole sentence on two lines rather than a cut one.
    let more = crate::widgets::wrapped(t, Role::Dim, &context, width);
    let label = ["Writing to disk", "Disk writes", "Writes"];
    let label = fitting(&label, room.saturating_sub(value.width() + 1));
    Part {
        head: head(cx, &label, value, width),
        bar: None,
        more,
    }
}
