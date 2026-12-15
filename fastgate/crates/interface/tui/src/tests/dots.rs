//! A project has one colour: the same dot on every page, after a sort, a find and a range.

use crate::pages::Page;
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::collections::BTreeMap;

/// The names that follow a dot on the screen, each with the dot's colour.
fn dots(buffer: &Buffer) -> Vec<(String, Color)> {
    let area = buffer.area;
    let mut found = Vec::new();
    for y in 0..area.height {
        for x in 0..area.width.saturating_sub(2) {
            let cell = &buffer[(x, y)];
            if cell.symbol() != "●" || buffer[(x + 1, y)].symbol() != " " {
                continue;
            }
            let name: String = (x + 2..area.width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .take_while(|s| s != " " && s != "│" && s != "…")
                .collect();
            if let Some(colour) = cell.style().fg.filter(|_| !name.is_empty()) {
                found.push((name, colour));
            }
        }
    }
    found
}

#[test]
fn a_project_has_one_colour_on_every_page() {
    let mut keys: Vec<String> = Page::ALL
        .iter()
        .filter_map(|p| p.key())
        .map(String::from)
        .collect();
    keys.extend(
        [
            "2 s s",
            "4 s",
            "2 / harbor enter",
            "4 t",
            "5 t t",
            "3 t",
            "6 v b",
        ]
        .map(String::from),
    );
    let mut seen: BTreeMap<String, (Color, String)> = BTreeMap::new();
    for keys in &keys {
        for (width, height) in [(120, 36), (160, 48)] {
            let mut stage = Stage::new(story()).theme(Theme::exact(Scheme::Violet));
            stage.styled(width, height);
            stage.press(keys);
            for (name, colour) in dots(&stage.styled(width, height)) {
                let (first, at) = seen.entry(name.clone()).or_insert((colour, keys.clone()));
                assert_eq!(
                    *first, colour,
                    "{name} on `{keys}` at {width} against `{at}`"
                );
            }
        }
    }
    assert!(
        seen.values().all(|(c, _)| *c != Color::Reset),
        "the dots have colour: {seen:?}"
    );
    for project in ["harbor", "fastgate", "notebook", "lumen"] {
        assert!(
            seen.contains_key(project),
            "{project} has a dot somewhere: {seen:?}"
        );
    }
}
