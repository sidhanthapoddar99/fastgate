//! A project has one colour and one name: the same dot on every page, after a sort, a find and a
//! range, and the same name, told apart by its folder from another of that name.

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
            "3 >harbor s s",
            "5 s",
            "3 >harbor / harbor enter",
            "5 t",
            "6 t t",
            "4 t",
            "7 v b",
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

/// The story with notebook and lumen turned into two more clones of fastgate, in the folders a
/// throwaway clone takes: three projects of one name.
fn three_of_one_name() -> fastgate_status::Status {
    let text = serde_json::to_string(&story()).expect("the story is a document");
    let text = text
        .replace("notebook-5e6f7a8b9c0d", "fastgate-ad62f7348788")
        .replace(
            "/home/dev/projects/notebook",
            "/home/dev/.cache/fg-merge-diag-20261219/fastgate",
        )
        .replace("lumen-1f2e3d4c5b6a", "fastgate-566f31220f00")
        .replace(
            "/home/dev/projects/lumen",
            "/tmp/fg-merge-diag-20261219/fastgate",
        );
    serde_json::from_str(&text).expect("still a document")
}

/// Every `fastgate-` on the screen starts a whole ID on the Details panel's `ID` line.
fn ids_only_whole(screen: &str) -> Result<(), String> {
    for line in screen.lines() {
        for (at, _) in line.match_indices("fastgate-") {
            let id: String = line[at + 9..].chars().take(12).collect();
            let whole = id.len() == 12 && id.chars().all(|c| c.is_ascii_hexdigit());
            if !whole || !line.contains("ID  ") {
                return Err(line.to_owned());
            }
        }
    }
    Ok(())
}

#[test]
fn a_project_has_one_name_on_every_page_and_no_piece_of_an_id() {
    let labels = [
        "fastgate (projects)",
        "fastgate (.cache/fg-merge-diag-20261219)",
        "fastgate (tmp/fg-merge-diag-20261219)",
    ];
    let mut s = Stage::new(three_of_one_name());
    let mut seen = BTreeMap::new();
    // Now, Recent, the projects of Runs, Errors and Speed.
    for key in ["1", "2", "3", "4", "5"] {
        s.press(key);
        let screen = s.screen(220, 60);
        for label in labels {
            *seen.entry(label).or_insert(0) += usize::from(screen.contains(label));
        }
        if let Err(line) = ids_only_whole(&screen) {
            panic!("{key}: a piece of an ID: {line}\n{screen}");
        }
    }
    for label in labels {
        assert!(seen.get(label).is_some_and(|n| *n > 0), "{label} is shown");
    }
}
