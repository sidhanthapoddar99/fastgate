//! What `?` shows: why something of the selected row is not known, which parts are missing, the
//! keys, what the page's words mean, and the signs. The samples of bars come from the functions
//! that draw the pages, so they cannot differ from them.

mod signs;

use crate::app::App;
use crate::app::keys::{self, Where};
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::pages::Page;
use crate::shell::layout::INDENT;
use crate::theme::{Role, Theme};
use crate::widgets::{ends, halves, label, wrapped};
use ratatui::text::{Line, Span};
use signs::{bars, sample, signs};

/// The names of a list stand in this many columns.
const NAME: u16 = 18;
/// Where the right half of a wide screen starts.
const HALF: u16 = 60;

pub(crate) fn lines(app: &App) -> Vec<Line<'static>> {
    let (Some(cx), Some(shown)) = (app.cx(), &app.shown) else {
        return Vec::new();
    };
    let t = &app.theme;
    let width = app.size.0.saturating_sub(INDENT + 1);
    let over_run = app.mode.opened().is_some();
    let wide = cx.width > Width::Compact;
    let half = if wide { width - HALF } else { width };
    let mut lines = Vec::new();
    let (words, about) = if over_run {
        (RUN, ABOUT_RUN)
    } else {
        let row = shown.model.explain(&cx, app.selected());
        list(t, "The selected row", row, width, &mut lines);
        let gone = missing(&cx, app.page);
        list(t, "Not known right now", gone, width, &mut lines);
        (shown.fixed.words, shown.fixed.about)
    };
    keys_of(t, over_run, wide, half, &mut lines);
    lines.push(Line::default());
    title(t, "About this page", &mut lines);
    lines.extend(wrapped(t, Role::Text, about, width));
    lines.push(Line::default());
    let own = |(word, means): &(&str, &str)| ((*word).to_owned(), (*means).to_owned());
    pairs(t, words.iter().map(own).collect(), width, &mut lines);
    lines.push(Line::default());
    beside(signs(t, half), bars(t, half), wide, &mut lines);
    mark(t, lines, width)
}

/// Moves the lines in, and marks the first one with what closes the help.
fn mark(t: &Theme, lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(|mut line| {
            line.spans
                .insert(0, Span::raw(" ".repeat(usize::from(INDENT))));
            line
        })
        .collect();
    if let Some(first) = lines.first_mut() {
        let close = Line::from(t.span(Role::Dim, "Esc closes"));
        let mut text = std::mem::take(first);
        text.spans[0] = Span::raw(" ");
        text.spans.insert(1, t.span(Role::Accent, "▌"));
        text.spans.insert(2, Span::raw(" "));
        *first = ends(text, close, width + INDENT);
    }
    lines
}

fn title(t: &Theme, text: &str, lines: &mut Vec<Line<'static>>) {
    lines.push(Line::from(Span::styled(text.to_owned(), t.bold())));
}

/// A titled list, or nothing when there is nothing to say.
fn list(
    t: &Theme,
    name: &str,
    said: Vec<(String, String)>,
    width: u16,
    lines: &mut Vec<Line<'static>>,
) {
    if said.is_empty() {
        return;
    }
    title(t, name, lines);
    pairs(t, said, width, lines);
    lines.push(Line::default());
}

/// Each name with its text beside it, over as many lines as it needs.
fn pairs(t: &Theme, said: Vec<(String, String)>, width: u16, lines: &mut Vec<Line<'static>>) {
    for (name, text) in said {
        let name = fmt::fit(&name, usize::from(NAME) - 2);
        let texts = wrapped(t, Role::Text, &text, width.saturating_sub(NAME));
        for (at, text) in texts.into_iter().enumerate() {
            let name = if at == 0 { name.as_str() } else { "" };
            lines.push(label(t, name, NAME, text.spans));
        }
    }
}

/// Two columns, or one under the other on a narrow screen.
fn beside(
    left: Vec<Line<'static>>,
    right: Vec<Line<'static>>,
    wide: bool,
    lines: &mut Vec<Line<'static>>,
) {
    if wide {
        lines.extend(halves(left, right, HALF));
    } else {
        lines.extend(left);
        lines.push(Line::default());
        lines.extend(right);
    }
}

/// The parts that the page uses and the document does not have, each with the reason.
fn missing(cx: &Cx<'_>, page: Page) -> Vec<(String, String)> {
    use Page::{Disk, Errors, Improve, Now, Runs, Setup, Speed};
    let parts: [(&str, Option<Gap>, &[Page]); 9] = [
        ("The queue", cx.queue().err(), &[Now]),
        ("The machine", cx.machine().err(), &[Now]),
        ("fastgate's share", cx.share().err(), &[Now]),
        (
            "The runs",
            cx.commands().err(),
            &[Now, Runs, Errors, Speed, Disk, Improve],
        ),
        ("The tests", cx.cases().err(), &[Speed]),
        ("The suggestions", cx.insights().err(), &[Improve]),
        ("The settings", cx.config().err(), &[Improve, Setup]),
        ("The disks", cx.disks().err(), &[Now, Disk, Setup]),
        ("The build folders", cx.builds().err(), &[Disk]),
    ];
    let parts = parts.into_iter().filter_map(|(name, gap, pages)| {
        let gap = gap.filter(|gap| pages.contains(&page) && *gap != Gap::Reading)?;
        Some((name.to_owned(), gap.why().to_owned()))
    });
    let local = match &cx.doc.local {
        Some(part) => part.why().map(str::to_owned),
        None => Some("this document comes from an older fastgate, which did not read it".into()),
    };
    let local = local.map(|why| ("The local time".to_owned(), why));
    parts.chain(local).collect()
}

const ABOUT_RUN: &str = "One run: where its time went, what failed, and its log.";
const RUN: &[(&str, &str)] = &[
    (
        "Time line",
        "Each target from its start to its end, on the scale of the whole run.",
    ),
    (
        "The log",
        "The output of the marked target. It opens at the first failure.",
    ),
    (
        "Reused",
        "No input that the target declares has changed since it passed, so it did not run again.",
    ),
];

/// The keys that work here, from the table that reads them.
fn keys_of(t: &Theme, over_run: bool, wide: bool, room: u16, lines: &mut Vec<Line<'static>>) {
    let (place, name) = if over_run {
        (Where::Opened, "Keys in an opened run")
    } else {
        (Where::Page, "Keys, the same on every page")
    };
    title(t, name, lines);
    let all = keys::TABLE
        .iter()
        .filter(|k| k.at.contains(&place) && !k.help.is_empty());
    let keys: Vec<Vec<Line<'static>>> = all
        .map(|k| sample(t, vec![Span::styled(k.name, t.bold())], k.help, 11, room))
        .collect();
    if wide {
        // A key stays whole in one column, also when its text takes two lines.
        let (left, right) = keys.split_at(keys.len().div_ceil(2));
        lines.extend(halves(left.concat(), right.concat(), HALF));
    } else {
        lines.extend(keys.concat());
    }
}
