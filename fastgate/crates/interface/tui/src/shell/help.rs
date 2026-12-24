//! What `?` shows: why something of the selected row is not known, which parts are missing, the
//! keys, what the page's words mean, and the signs. The samples of bars come from the functions
//! that draw the pages, so they cannot differ from them.

mod signs;

use crate::app::App;
use crate::app::keys::{self, Where};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::Page;
use crate::theme::{Role, Theme};
use crate::widgets::panel::{self, Head, SIDES};
use crate::widgets::{label, wrapped};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use signs::{bars, sample, signs};

/// The names of a list stand in this many columns.
const NAME: u16 = 18;
/// From this page width on, the boxes stand in two columns.
const TWO: u16 = 90;
/// The left column's share of the width, in percent.
const LEFT: u16 = 55;

/// The boxes of the help, in the order they are read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Row,
    Missing,
    Keys,
    About,
    Signs,
    Bars,
}

const KINDS: [Kind; 6] = [
    Kind::Row,
    Kind::Missing,
    Kind::Keys,
    Kind::About,
    Kind::Signs,
    Kind::Bars,
];

/// One box: its title, whether it has the keys, and its lines.
struct Part {
    title: String,
    focused: bool,
    lines: Vec<Line<'static>>,
}

/// The boxes of the help laid out on a sheet as wide as the page and as tall as they need. The
/// page shows a window of it, so drawing and scrolling read the same height.
pub(crate) struct Sheet {
    pub(crate) height: u16,
    boxes: Vec<(Rect, Part)>,
}

pub(crate) fn sheet(app: &App, width: u16) -> Sheet {
    let mut sheet = Sheet {
        height: 0,
        boxes: Vec::new(),
    };
    let (Some(cx), Some(_)) = (app.cx(), &app.shown) else {
        return sheet;
    };
    let columns = columns(width);
    let mut tops = vec![0u16; columns.len()];
    for kind in KINDS {
        // What explains the selected row takes the whole width, so its sentences stay long. Keys
        // and signs stand at the right, beside what the page's words say.
        let (x, w, at) = match kind {
            Kind::Row | Kind::Missing => (0, width, None),
            Kind::Keys | Kind::Signs if columns.len() > 1 => (columns[1].0, columns[1].1, Some(1)),
            _ => (columns[0].0, columns[0].1, Some(0)),
        };
        let Some(part) = part(app, &cx, kind, w.saturating_sub(SIDES)) else {
            continue;
        };
        let height = u16::try_from(part.lines.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        let top = match at {
            Some(at) => tops[at],
            None => tops.iter().copied().max().unwrap_or(0),
        };
        sheet.boxes.push((Rect::new(x, top, w, height), part));
        match at {
            Some(at) => tops[at] = top.saturating_add(height),
            None => tops.fill(top.saturating_add(height)),
        }
    }
    sheet.height = tops.into_iter().max().unwrap_or(0);
    sheet
}

/// Where each column starts and how wide it is.
fn columns(width: u16) -> Vec<(u16, u16)> {
    if width < TWO {
        return vec![(0, width)];
    }
    let left = width * LEFT / 100;
    vec![(0, left), (left + 1, width - left - 1)]
}

/// The help in `page`, from row `top` of its sheet.
pub(crate) fn draw(app: &App, buf: &mut Buffer, page: Rect, top: usize) {
    let t = &app.theme;
    let sheet = sheet(app, page.width);
    let height = sheet.height.max(1);
    let mut canvas = Buffer::empty(Rect::new(0, 0, page.width, height));
    // What lies between the boxes looks like the page around them.
    canvas.set_style(canvas.area, buf[(page.x, page.y)].style());
    for (rect, part) in sheet.boxes {
        let head = Head::new(part.title).focused(part.focused);
        let inner = panel::draw(t, &mut canvas, rect, &head);
        panel::fill(&mut canvas, inner, part.lines);
    }
    let top = u16::try_from(top).unwrap_or(u16::MAX);
    for y in 0..page.height {
        let Some(row) = top.checked_add(y).filter(|row| *row < height) else {
            break;
        };
        for x in 0..page.width {
            buf[(page.x + x, page.y + y)] = canvas[(x, row)].clone();
        }
    }
}

/// The lines of one box at `width` inside its edges. `None` when it has nothing to say.
fn part(app: &App, cx: &Cx<'_>, kind: Kind, width: u16) -> Option<Part> {
    let t = &app.theme;
    let over_run = app.mode.opened().is_some();
    let shown = app.shown.as_ref()?;
    let (title, lines) = match kind {
        Kind::Row if !over_run => {
            let said = shown.model.explain(cx, app.selected());
            ("The selected row".to_owned(), pairs(t, said, width))
        }
        Kind::Missing if !over_run => {
            let gone = missing(cx, app.page);
            ("Not known right now".to_owned(), pairs(t, gone, width))
        }
        Kind::Row | Kind::Missing => return None,
        Kind::Keys => keys_of(t, over_run, width),
        Kind::About => about(app, over_run, width),
        Kind::Signs => ("Signs".to_owned(), signs(t, width)),
        Kind::Bars => ("Bars and charts".to_owned(), bars(t, width)),
    };
    (!lines.is_empty()).then(|| Part {
        title,
        focused: kind == Kind::Keys,
        lines,
    })
}

/// What the page is for, and what its words mean.
fn about(app: &App, over_run: bool, width: u16) -> (String, Vec<Line<'static>>) {
    let t = &app.theme;
    let (title, words, about) = match (over_run, &app.shown) {
        (true, _) | (false, None) => ("About an opened run".to_owned(), RUN, ABOUT_RUN),
        (false, Some(shown)) => (
            format!("About {}", app.page.title()),
            shown.fixed.words,
            shown.fixed.about,
        ),
    };
    let mut lines = wrapped(t, Role::Text, about, width);
    let own = |(word, means): &(&str, &str)| ((*word).to_owned(), (*means).to_owned());
    let mut said: Vec<(String, String)> = words.iter().map(own).collect();
    let known = app.cx().map_or(0, |cx| cx.temporary());
    let toggle = crate::shell::bars::filter::narrowed_says(app.page).filter(|_| !over_run);
    said.extend(toggle.map(|says| ("narrowed".to_owned(), says.to_owned())));
    let toggle = crate::shell::bars::filter::temporary_says(app.page);
    let toggle = toggle.filter(|_| !over_run && known > 0);
    said.extend(toggle.map(|says| ("temporary".to_owned(), says.to_owned())));
    let pairs = pairs(t, said, width);
    if !pairs.is_empty() {
        lines.push(Line::default());
        lines.extend(pairs);
    }
    (title, lines)
}

/// Each name with its text beside it, over as many lines as it needs.
fn pairs(t: &Theme, said: Vec<(String, String)>, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (name, text) in said {
        let name = fmt::fit(&name, usize::from(NAME) - 2);
        let texts = wrapped(t, Role::Text, &text, width.saturating_sub(NAME));
        for (at, text) in texts.into_iter().enumerate() {
            let name = if at == 0 { name.as_str() } else { "" };
            lines.push(label(t, name, NAME, text.spans));
        }
    }
    lines
}

/// The parts that the page uses and the document does not have, each with the reason.
fn missing(cx: &Cx<'_>, page: Page) -> Vec<(String, String)> {
    use Page::{Disk, Errors, Global, Improve, Now, Runs, Speed, Vulnerabilities};
    let parts: [(&str, Option<Gap>, &[Page]); 10] = [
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
        (
            "The packages",
            cx.vulnerabilities().err(),
            &[Vulnerabilities],
        ),
        ("The settings", cx.config().err(), &[Improve, Global]),
        ("The disks", cx.disks().err(), &[Now, Disk, Global]),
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
        "The run itself with its parts, then each target from its start to its end on the same \
         scale. A run's details show the same.",
    ),
    (
        "The graph",
        "What needed what, from left to right: scripts, checks, tests. v or a click on its name \
         shows it, also in a run's details. ◂ marks what ended last, so the run could not end \
         before it, and a thick line leads there from the script it started after. Many targets \
         that need the same are one line with a count: a click on it shows each, and z shows all.",
    ),
    (
        "Its signs",
        "✓ passed, = reused, ✗ failed, ! not run, – stopped, ▶ running, ▷ building, · ready to \
         start, … waits for a script, ? not recorded.",
    ),
    (
        "The table",
        "What the time of each target went into, in the colours of the bars, the threads it kept \
         busy, its memory and what it wrote. The mouse over a row says all that is known of it, a click chooses \
         its target, and the wheel moves the rows.",
    ),
    (
        "Others",
        "Getting ready, finishing up, and time that was neither a wait, a build nor a test.",
    ),
    (
        "whole run",
        "The run on its own clock, which counts each moment once: as built while anything \
         builds, as tested while only tests run. Targets run side by side, so their rows do not \
         add up to it. Its busy threads are over the time it built and tested, without its wait.",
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
fn keys_of(t: &Theme, over_run: bool, width: u16) -> (String, Vec<Line<'static>>) {
    let (place, name) = if over_run {
        (Where::Opened, "Keys in an opened run")
    } else {
        (Where::Page, "Keys in the menu, then on every page")
    };
    // Over a page, the menu's own keys come first: those that only the menu has.
    let menu = keys::TABLE
        .iter()
        .filter(|k| !over_run && k.at.contains(&Where::Menu) && !k.at.contains(&Where::Page));
    let here = keys::TABLE.iter().filter(|k| k.at.contains(&place));
    let all = menu.chain(here).filter(|k| !k.help.is_empty());
    let lines = all
        .flat_map(|k| sample(t, vec![Span::styled(k.name, t.bold())], k.help, 11, width))
        .collect();
    (name.to_owned(), lines)
}
