//! Draws a screen of the made-up story as an SVG picture in its real colours, so a page can be
//! judged by eye and not only as text. It runs only when asked:
//!
//! `FASTGATE_PICTURES=<folder> cargo test -p fastgate-tui pictures -- --ignored`
//!
//! Each shot is drawn dark, in its theme, and light, as `<name>-light.svg`: the `terminal` theme
//! on the light colours of a terminal, since no theme of its own is light. `FASTGATE_PICTURE=readme`
//! draws the README's pictures as `tui-<page>-dark.svg` and `tui-<page>-light.svg`, and
//! `tui-now-onyx.svg`, a pure black theme, dark only. `FASTGATE_PICTURE=gif` and `data` write the
//! frames and the documents of the tour over the moving story instead.

use super::{Stage, graphs, story, with_run, with_running};
use crate::theme::{Scheme, Theme};
use fastgate_status::Status;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use std::fmt::Write as _;
use std::path::Path;

const CELL_W: f64 = 8.4;
const CELL_H: f64 = 19.0;
const FONT: f64 = 14.0;

/// The README's pictures: the default theme for dark, and a terminal's light colours. They are
/// tall enough for the blank lines between the menu's groups. The one of the runs is scrolled down
/// to the time line in its detail.
const README: &[(&str, &str, (u16, u16))] = &[
    ("tui-now", "", (120, 40)),
    ("tui-projects", "4", (120, 40)),
    (
        "tui-runs",
        "3 >harbor J J J J J J J J J J J J J J J J J J J J J J J J",
        (120, 40),
    ),
    ("tui-activity", "7 >* v", (120, 40)),
];

/// The README's picture of a pure black theme, drawn only dark, since its point is the black.
const README_BLACK: (&str, &str, (u16, u16), Scheme) =
    ("tui-now-onyx", "", (120, 40), Scheme::Onyx);

/// The 16 colours of a light terminal, as the README's other pictures of a terminal have them:
/// black, red, green, yellow, blue, magenta, cyan and white, then their bright forms.
const LIGHT: [&str; 16] = [
    "#1f2328", "#c21c2c", "#1a7f37", "#8a5a00", "#1f6feb", "#0a4a9c", "#3d90ee", "#6e7781",
    "#8c959f", "#cf222e", "#1a7f37", "#9a6700", "#4a94ea", "#8fc1f7", "#4a94ea", "#57606a",
];

/// The ground and ink where a cell keeps the terminal's own, dark and light.
const DARK_PAPER: (&str, &str) = ("#0e1016", "#d6dae4");
const LIGHT_PAPER: (&str, &str) = ("#ffffff", "#1f2328");

/// The pictures that are drawn: a name, the keys, the size and the theme.
const SHOTS: &[(&str, &str, (u16, u16), Scheme)] = &[
    ("now", "", (120, 36), Scheme::Violet),
    (
        "opened",
        "3 >harbor down down down down down down down down down down down enter",
        (120, 36),
        Scheme::Violet,
    ),
    (
        "opened-160",
        "3 >harbor down down down down down down down down down down down enter",
        (160, 48),
        Scheme::Violet,
    ),
    ("now-80", "", (80, 24), Scheme::Violet),
    ("now-30", "", (120, 30), Scheme::Violet),
    ("now-40", "", (120, 40), Scheme::Violet),
    ("now-160", "", (160, 48), Scheme::Violet),
    ("runs", "3 >harbor", (120, 36), Scheme::Violet),
    ("runs-80", "3 >harbor", (80, 24), Scheme::Violet),
    ("runs-160", "3 >harbor", (160, 48), Scheme::Violet),
    ("recent-115", "2", (115, 60), Scheme::Violet),
    ("projects-115", "3", (115, 60), Scheme::Violet),
    ("harbor-115", "3 >harbor", (115, 60), Scheme::Violet),
    ("errors-projects", "4", (120, 36), Scheme::Violet),
    ("errors", "4 >harbor", (120, 36), Scheme::Violet),
    ("speed-projects", "5", (120, 36), Scheme::Violet),
    ("speed", "5 >fastgate", (120, 36), Scheme::Violet),
    ("disk-projects", "6", (120, 36), Scheme::Violet),
    ("disk", "6 >harbor", (120, 36), Scheme::Violet),
    ("improve-projects", "8", (120, 36), Scheme::Violet),
    ("improve", "8 >fastgate", (120, 36), Scheme::Violet),
    ("errors-160", "4 >harbor", (160, 48), Scheme::Violet),
    ("improve-160", "8 >fastgate", (160, 48), Scheme::Violet),
    ("setup", "9", (120, 36), Scheme::Violet),
    ("speed-160", "5 >fastgate", (160, 48), Scheme::Violet),
    ("setup-160", "9", (160, 48), Scheme::Violet),
    ("help", "?", (120, 36), Scheme::Violet),
    ("help-80", "?", (80, 24), Scheme::Violet),
    ("help-160", "?", (160, 48), Scheme::Violet),
    ("activity-projects", "7", (120, 40), Scheme::Violet),
    ("activity", "7 >*", (120, 40), Scheme::Violet),
    ("activity-runs", "7 >* v", (120, 36), Scheme::Violet),
    ("activity-machine", "7 >* v v", (120, 36), Scheme::Violet),
    ("activity-agents", "7 >* v v v", (120, 36), Scheme::Violet),
    (
        "activity-calendar",
        "7 >* v v v v t t",
        (120, 36),
        Scheme::Violet,
    ),
    ("activity-80", "7 >* v", (80, 24), Scheme::Violet),
    ("activity-160", "7 >* v", (160, 48), Scheme::Violet),
    ("now-failed", "down down down", (190, 56), Scheme::Violet),
    (
        "runs-failed",
        "3 >harbor down down down down down down down down down down down",
        (190, 56),
        Scheme::Violet,
    ),
    (
        "runs-not-run",
        "3 >harbor down down down down down down",
        (190, 56),
        Scheme::Violet,
    ),
    (
        "turn-on",
        "@Global / bytes enter",
        (160, 36),
        Scheme::Violet,
    ),
    (
        "turn-on-box",
        "@Global / bytes enter enter",
        (160, 36),
        Scheme::Violet,
    ),
    (
        "turn-on-80",
        "@Global / bytes enter enter",
        (80, 30),
        Scheme::Violet,
    ),
    ("onyx-now", "", (120, 36), Scheme::Onyx),
    ("onyx-runs", "3 >harbor", (120, 36), Scheme::Onyx),
    ("abyss-now", "", (120, 36), Scheme::Abyss),
    ("abyss-runs", "3 >harbor", (120, 36), Scheme::Abyss),
    ("ember-now", "", (120, 36), Scheme::Ember),
    ("ember-runs", "3 >harbor", (120, 36), Scheme::Ember),
    (
        "vulnerabilities-projects",
        "@Vulnerable",
        (120, 36),
        Scheme::Violet,
    ),
    (
        "vulnerabilities",
        "@Vulnerable >harbor",
        (120, 36),
        Scheme::Violet,
    ),
    (
        "vulnerabilities-80",
        "@Vulnerable >harbor",
        (80, 24),
        Scheme::Violet,
    ),
    (
        "vulnerabilities-160",
        "@Vulnerable >harbor",
        (160, 48),
        Scheme::Violet,
    ),
    ("remote-ci", "@Remote_CI", (120, 40), Scheme::Violet),
    ("slop-guard", "@AI_slop_guard", (120, 40), Scheme::Violet),
    ("code-quality", "@Code_quality", (120, 40), Scheme::Violet),
];

/// What the runs say together, each tab at both of [`STUDY_SIZES`].
const STUDY: &[(&str, &str)] = &[
    ("analytics-projects", "@Analytics"),
    ("analytics-summary", "@Analytics >*"),
    ("analytics-compare", "@Analytics >* v"),
    ("analytics-waits", "@Analytics >* v v"),
    ("analytics-reuse", "@Analytics >* v v v"),
    ("analytics-failures", "@Analytics >* v v v v"),
    ("improve-list", "8 >fastgate"),
    // With what it leaves out, and what can be done about the second row.
    ("improve-ways", "8 >fastgate l down"),
];
const STUDY_SIZES: [(u16, u16); 2] = [(120, 40), (190, 60)];

/// The sizes that a run is drawn at: the smallest window, where its graph is a tree, and two more.
const RUN_SIZES: [(u16, u16); 3] = [(80, 20), (120, 40), (190, 60)];

/// The name of a picture, its document and the keys to it.
type Sample = (&'static str, fn() -> Status, &'static str);

/// A run of each shape in both of its pictures, with the keys to it, at each of [`RUN_SIZES`].
const RUNS: &[Sample] = &[
    (
        "run-time-line",
        || with_run(graphs::thirteen(false)),
        "3 >harbor enter",
    ),
    (
        "run-graph",
        || with_run(graphs::thirteen(false)),
        "3 >harbor enter v",
    ),
    (
        "run-graph-red",
        || with_run(graphs::thirteen(true)),
        "3 >harbor enter v",
    ),
    (
        "run-graph-100-red",
        || with_run(graphs::hundred(true)),
        "3 >harbor enter v",
    ),
    (
        "run-graph-details",
        || with_run(graphs::thirteen(false)),
        "3 >harbor v",
    ),
    (
        "run-now-list",
        || with_running(graphs::thirteen_now(false)),
        "1",
    ),
    (
        "run-now-graph",
        || with_running(graphs::thirteen_now(false)),
        "1 v",
    ),
    (
        "run-now-100",
        || with_running(graphs::hundred_now(true)),
        "1 v",
    ),
];

#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let Some(folder) = std::env::var_os("FASTGATE_PICTURES") else {
        return;
    };
    let only = std::env::var("FASTGATE_PICTURE").unwrap_or_default();
    match only.as_str() {
        "gif" => return super::tour::write_frames(Path::new(&folder)),
        "data" => return super::tour::write_data(Path::new(&folder)),
        _ => {}
    }
    let wanted = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    let folder = Path::new(&folder);
    for (name, keys, size, scheme) in SHOTS.iter().filter(|s| wanted(s.0)) {
        draw(
            folder,
            &format!("{name}.svg"),
            keys,
            *size,
            Theme::exact(*scheme),
            None,
        );
        let light = Theme::exact(Scheme::Terminal);
        draw(
            folder,
            &format!("{name}-light.svg"),
            keys,
            *size,
            light,
            Some(&LIGHT),
        );
    }
    for (name, keys) in STUDY.iter().filter(|s| wanted(s.0)) {
        for size in STUDY_SIZES {
            let file = format!("{name}-{}x{}.svg", size.0, size.1);
            let dark = Theme::exact(Scheme::Violet);
            draw(folder, &file, keys, size, dark, None);
        }
    }
    for (name, doc, keys) in RUNS.iter().filter(|s| wanted(s.0)) {
        for size in RUN_SIZES {
            let file = format!("{name}-{}x{}.svg", size.0, size.1);
            let dark = Theme::exact(Scheme::Violet);
            draw_of(doc(), &folder.join(file), keys, (size, dark, None));
        }
    }
    if !only.split(',').any(|o| o == "readme") {
        return;
    }
    for (name, keys, size) in README {
        let dark = Theme::exact(Scheme::Violet);
        draw(folder, &format!("{name}-dark.svg"), keys, *size, dark, None);
        let light = Theme::exact(Scheme::Terminal);
        draw(
            folder,
            &format!("{name}-light.svg"),
            keys,
            *size,
            light,
            Some(&LIGHT),
        );
    }
    let (name, keys, size, scheme) = README_BLACK;
    let black = Theme::exact(scheme);
    draw(folder, &format!("{name}.svg"), keys, size, black, None);
}

/// One picture: the story after these keys, at this size, in this theme. `ansi` gives the
/// terminal's 16 colours for a theme that uses them, and makes the paper light.
fn draw(
    folder: &Path,
    file: &str,
    keys: &str,
    (w, h): (u16, u16),
    theme: Theme,
    ansi: Option<&[&str; 16]>,
) {
    draw_of(story(), &folder.join(file), keys, ((w, h), theme, ansi));
}

/// How a picture looks: its size, its theme and a terminal's own colours, as for [`draw`].
type Look<'a> = ((u16, u16), Theme, Option<&'a [&'a str; 16]>);

/// The same for any document.
fn draw_of(mut doc: Status, file: &Path, keys: &str, ((w, h), theme, ansi): Look<'_>) {
    // A picture shows the version this checkout builds, not the story's own.
    doc.fastgate = version();
    let mut stage = Stage::new(doc).theme(theme);
    stage.styled(w, h);
    stage.press(keys);
    let buffer = stage.styled(w, h);
    std::fs::write(file, svg(&buffer, ansi)).expect("writing the picture");
}

pub(super) fn version() -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../VERSION");
    let text = std::fs::read_to_string(file).expect("reading the version of this checkout");
    text.trim().to_owned()
}

fn hex(color: Color, or: &str, ansi: Option<&[&str; 16]>) -> String {
    let named = [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ];
    match (color, ansi) {
        (Color::Rgb(r, g, b), _) => format!("#{r:02x}{g:02x}{b:02x}"),
        (Color::Reset, _) => or.to_owned(),
        (other, Some(ansi)) => match named.iter().position(|c| *c == other) {
            Some(at) => ansi[at].to_owned(),
            None => or.to_owned(),
        },
        (other, None) => format!("{other:?}"),
    }
}

pub(super) fn svg(buffer: &Buffer, ansi: Option<&[&str; 16]>) -> String {
    let (paper, ink) = if ansi.is_some() {
        LIGHT_PAPER
    } else {
        DARK_PAPER
    };
    let area = buffer.area;
    let (w, h) = (
        f64::from(area.width) * CELL_W,
        f64::from(area.height) * CELL_H,
    );
    let mut out = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}' viewBox='0 0 {w} {h}'>\
         <style>text{{font-family:'DejaVu Sans Mono',monospace;font-size:{FONT}px;white-space:pre}}</style>"
    );
    // One sheet of paper, then only the cells with a ground of their own, so no seam shows
    // between cells.
    let _ = write!(out, "<rect width='{w}' height='{h}' fill='{paper}'/>");
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            let bg = hex(cell.bg, paper, ansi);
            if bg == paper {
                continue;
            }
            let (px, py) = (f64::from(x) * CELL_W, f64::from(y) * CELL_H);
            let _ = write!(
                out,
                "<rect x='{px}' y='{py}' width='{}' height='{CELL_H}' fill='{bg}'/>",
                CELL_W + 0.4
            );
        }
    }
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            let symbol = cell.symbol();
            if symbol.trim().is_empty() {
                continue;
            }
            let fg = hex(cell.fg, ink, ansi);
            let bold = cell.modifier.contains(Modifier::BOLD);
            let dim = cell.modifier.contains(Modifier::DIM);
            let under = cell.modifier.contains(Modifier::UNDERLINED);
            let (px, py) = (f64::from(x) * CELL_W, f64::from(y) * CELL_H + 14.5);
            let text = symbol
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            if let Some(shape) = shape(symbol.chars().next().unwrap_or(' '), px, py - 14.5, &fg) {
                out.push_str(&shape);
                continue;
            }
            let _ = write!(
                out,
                "<text x='{px}' y='{py}' fill='{fg}'{}{}{}>{text}</text>",
                if bold { " font-weight='bold'" } else { "" },
                if dim { " opacity='0.6'" } else { "" },
                match under {
                    true => " text-decoration='underline'",
                    false => "",
                },
            );
        }
    }
    out.push_str("</svg>");
    out
}

/// Lines and blocks drawn as shapes the size of the cell, so they join as in a terminal.
fn shape(c: char, x: f64, y: f64, fg: &str) -> Option<String> {
    let (w, h) = (CELL_W, CELL_H);
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let line = |d: String, width: f64| {
        format!("<path d='{d}' stroke='{fg}' stroke-width='{width}' fill='none'/>")
    };
    let rect = |x0: f64, y0: f64, rw: f64, rh: f64| {
        format!("<rect x='{x0}' y='{y0}' width='{rw}' height='{rh}' fill='{fg}'/>")
    };
    let r = 4.0;
    Some(match c {
        '─' => line(format!("M{x} {cy}H{}", x + w), 1.0),
        '━' => line(format!("M{x} {cy}H{}", x + w), 2.2),
        '│' => line(format!("M{cx} {y}V{}", y + h), 1.0),
        '╭' => line(
            format!(
                "M{} {cy}H{}Q{cx} {cy} {cx} {}V{}",
                x + w,
                cx + r,
                cy + r,
                y + h
            ),
            1.0,
        ),
        '╮' => line(
            format!("M{x} {cy}H{}Q{cx} {cy} {cx} {}V{}", cx - r, cy + r, y + h),
            1.0,
        ),
        '╰' => line(
            format!("M{cx} {y}V{}Q{cx} {cy} {} {cy}H{}", cy - r, cx + r, x + w),
            1.0,
        ),
        '╯' => line(
            format!("M{cx} {y}V{}Q{cx} {cy} {} {cy}H{x}", cy - r, cx - r),
            1.0,
        ),
        '█' => rect(x, y, w + 0.4, h),
        '▌' => rect(x, y, w / 2.0, h),
        '▐' => rect(cx, y, w / 2.0, h),
        '▀' => rect(x, y, w + 0.4, h / 2.0),
        '▄' => rect(x, cy, w + 0.4, h / 2.0),
        '▁'..='▇' => {
            let n = f64::from(c as u32 - '▁' as u32 + 1);
            rect(x, y + h - h * n / 8.0, w + 0.4, h * n / 8.0)
        }
        '▉'..='▏' => {
            let n = f64::from('▏' as u32 - c as u32 + 1);
            rect(x, y, w * n / 8.0, h)
        }
        _ => return None,
    })
}
