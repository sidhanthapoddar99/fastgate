//! Draws a screen of the made-up story as an SVG picture in its real colours, so a page can be
//! judged by eye and not only as text. It runs only when asked:
//!
//! `FASTGATE_PICTURES=<folder> cargo test -p fastgate-tui pictures -- --ignored`

use super::{Stage, story};
use crate::theme::{Scheme, Theme};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use std::fmt::Write as _;
use std::path::Path;

const CELL_W: f64 = 8.4;
const CELL_H: f64 = 19.0;
const FONT: f64 = 14.0;

/// The pictures that are drawn: a name, the keys, the size and the theme.
const SHOTS: &[(&str, &str, (u16, u16), Scheme)] = &[
    ("now", "", (120, 36), Scheme::Violet),
    (
        "opened",
        "2 down down down down down down down down down down down enter",
        (120, 36),
        Scheme::Violet,
    ),
    (
        "opened-160",
        "2 down down down down down down down down down down down enter",
        (160, 48),
        Scheme::Violet,
    ),
    ("now-80", "", (80, 24), Scheme::Violet),
    ("now-160", "", (160, 48), Scheme::Violet),
    ("runs", "2", (120, 36), Scheme::Violet),
    ("errors", "3", (120, 36), Scheme::Violet),
    ("speed", "4", (120, 36), Scheme::Violet),
    ("disk", "5", (120, 36), Scheme::Violet),
    ("improve", "7", (120, 36), Scheme::Violet),
    ("errors-160", "3", (160, 48), Scheme::Violet),
    ("improve-160", "7", (160, 48), Scheme::Violet),
    ("setup", "8", (120, 36), Scheme::Violet),
    ("speed-160", "4", (160, 48), Scheme::Violet),
    ("setup-160", "8", (160, 48), Scheme::Violet),
    ("help", "?", (120, 36), Scheme::Violet),
    ("help-80", "?", (80, 24), Scheme::Violet),
    ("help-160", "?", (160, 48), Scheme::Violet),
    ("analytics", "6", (120, 36), Scheme::Violet),
    ("analytics-runs", "6 v", (120, 36), Scheme::Violet),
    ("analytics-machine", "6 v v", (120, 36), Scheme::Violet),
    ("analytics-agents", "6 v v v", (120, 36), Scheme::Violet),
    (
        "analytics-activity",
        "6 v v v v t t",
        (120, 36),
        Scheme::Violet,
    ),
    ("analytics-80", "6 v", (80, 24), Scheme::Violet),
    ("analytics-160", "6 v", (160, 48), Scheme::Violet),
];

#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let Some(folder) = std::env::var_os("FASTGATE_PICTURES") else {
        return;
    };
    let only = std::env::var("FASTGATE_PICTURE").unwrap_or_default();
    for (name, keys, (w, h), scheme) in SHOTS {
        if !only.is_empty() && !only.split(',').any(|o| o == *name) {
            continue;
        }
        let mut doc = story();
        // A picture shows the version this checkout builds, not the story's own.
        doc.fastgate = version();
        let mut stage = Stage::new(doc).theme(Theme::exact(*scheme));
        stage.styled(*w, *h);
        stage.press(keys);
        let buffer = stage.styled(*w, *h);
        let path = Path::new(&folder).join(format!("{name}.svg"));
        std::fs::write(&path, svg(&buffer)).expect("writing the picture");
    }
}

fn version() -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../VERSION");
    let text = std::fs::read_to_string(file).expect("reading the version of this checkout");
    text.trim().to_owned()
}

fn hex(color: Color, or: &str) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => or.to_owned(),
        other => format!("{other:?}"),
    }
}

fn svg(buffer: &Buffer) -> String {
    let area = buffer.area;
    let (w, h) = (
        f64::from(area.width) * CELL_W,
        f64::from(area.height) * CELL_H,
    );
    let mut out = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}' viewBox='0 0 {w} {h}'>\
         <style>text{{font-family:'DejaVu Sans Mono',monospace;font-size:{FONT}px;white-space:pre}}</style>"
    );
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            let bg = hex(cell.bg, "#0e1016");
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
            let fg = hex(cell.fg, "#d6dae4");
            let bold = cell.modifier.contains(Modifier::BOLD);
            let dim = cell.modifier.contains(Modifier::DIM);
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
                "<text x='{px}' y='{py}' fill='{fg}'{}{}>{text}</text>",
                if bold { " font-weight='bold'" } else { "" },
                if dim { " opacity='0.6'" } else { "" },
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
