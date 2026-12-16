//! A tour of the view over the moving story, as frames for a moving picture: Now, a run opened
//! from Runs, Runs again while harbor's api fails, Errors, Analytics, then Setup steps through the
//! themes to the one the tour ends in, and Now in it. It runs only when asked:
//!
//! `FASTGATE_PICTURES=<folder> FASTGATE_PICTURE=gif cargo test -p fastgate-tui pictures -- --ignored`
//!
//! writes `violet/` and `onyx/` there, eight numbered SVG frames a second, one folder a tour.
//! `FASTGATE_PICTURE=data` writes `data/status-<second>.json` instead: each second's document as
//! `fastgate status --machine --json` prints it.

use super::picture::{svg, version};
use super::timeline::{self, SECONDS};
use super::{Stage, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::Status;
use ratatui::buffer::Buffer;
use std::path::Path;

pub(crate) const FPS: u64 = 8;
const FRAME_MS: u64 = 1_000 / FPS;
const SIZE: (u16, u16) = (120, 36);

/// Keys, and when in milliseconds they are pressed. Six rows down in Runs is the harbor api run
/// that failed earlier today, under the two commands that end in the first seconds.
const KEYS: &[(u64, &str)] = &[
    (7_000, "2"),
    (7_750, "down"),
    (8_000, "down"),
    (8_250, "down"),
    (8_500, "down"),
    (8_750, "down"),
    (9_000, "down"),
    (9_750, "enter"),
    (13_000, "esc"),
    (17_000, "3"),
    (20_500, "6"),
    (22_500, "v"),
    (24_000, "8"),
    (24_250, "down"),
    (24_375, "down"),
    (24_500, "down"),
    (24_625, "down"),
    (24_750, "down"),
    (27_500, "1"),
];
/// Setup's theme is picked on during this time, from the first theme to the last.
const THEMES: (u64, u64) = (25_000, 27_000);

/// The tours whose pictures are made: the theme each starts in, and the one it ends in.
pub(crate) const TOURS: [(Scheme, Scheme); 2] =
    [(Scheme::Violet, Scheme::Onyx), (Scheme::Onyx, Scheme::Onyx)];

/// The keys of a tour that starts in one theme and ends in another: the next theme picked in Setup's
/// pop-up once for each step between them, or round all of them back to the same one.
fn keys(from: Scheme, to: Scheme) -> Vec<(u64, &'static str)> {
    let mut steps = 1;
    let mut at = from.next();
    while at != to {
        at = at.next();
        steps += 1;
    }
    let (start, end) = THEMES;
    let gap = (end - start) / (steps - 1).max(1) / FRAME_MS * FRAME_MS;
    // Each step opens the theme's pop-up, takes the next one and saves it; past the last theme
    // the next is the first.
    let mut at = from;
    let themes = (0..steps).map(|n| {
        let next = at.next();
        let wraps = Scheme::ALL.iter().position(|s| *s == next) == Some(0);
        at = next;
        let keys = if wraps {
            "enter home enter"
        } else {
            "enter down enter"
        };
        (start + n * gap, keys)
    });
    let mut all: Vec<(u64, &str)> = KEYS.iter().copied().chain(themes).collect();
    all.sort_by_key(|(ms, _)| *ms);
    all
}

/// The story at this second, showing the version this checkout builds.
fn document(s: u64) -> Status {
    let mut doc = timeline::at(s);
    doc.fastgate = version();
    doc
}

/// Every frame of one tour, and the stage where it ended.
pub(crate) fn play(from: Scheme, to: Scheme) -> (Vec<Buffer>, Stage) {
    let (w, h) = SIZE;
    let mut stage = Stage::new(document(0)).theme(Theme::exact(from));
    stage.styled(w, h);
    let keys = keys(from, to);
    let mut frames = Vec::new();
    for frame in 0..SECONDS * FPS {
        let ms = frame * FRAME_MS;
        if frame > 0 {
            stage.wait(FRAME_MS);
        }
        if ms > 0 && ms.is_multiple_of(1_000) {
            stage.document(document(ms / 1_000));
        }
        for (_, key) in keys.iter().filter(|(at, _)| *at == ms) {
            stage.press(key);
        }
        frames.push(stage.styled(w, h));
    }
    (frames, stage)
}

/// Each tour's frames as SVG pictures, in a folder named after the theme it starts in.
pub(super) fn write_frames(folder: &Path) {
    for (from, to) in TOURS {
        let dir = folder.join(from.name());
        std::fs::create_dir_all(&dir).expect("making the frames' folder");
        let (frames, _) = play(from, to);
        for (n, frame) in frames.iter().enumerate() {
            let file = dir.join(format!("{n:04}.svg"));
            std::fs::write(file, svg(frame, None)).expect("writing a frame");
        }
    }
}

/// Each second's document, as `fastgate status --machine --json` prints it.
pub(super) fn write_data(folder: &Path) {
    let dir = folder.join("data");
    std::fs::create_dir_all(&dir).expect("making the data's folder");
    for s in 0..=SECONDS {
        let text = serde_json::to_string_pretty(&envelope(&document(s))).expect("JSON");
        std::fs::write(dir.join(format!("status-{s:02}.json")), text + "\n")
            .expect("writing a document");
    }
}

/// The document inside the envelope every `--json` output shares.
pub(crate) fn envelope(doc: &Status) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "command": "status",
        "ok": true,
        "exit_code": 0,
        "diagnostics": [],
        "next": [],
        "status": doc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(frame: &Buffer) -> String {
        let area = frame.area;
        let row = |y| {
            (0..area.width)
                .map(|x| frame[(x, y)].symbol())
                .collect::<String>()
        };
        (0..area.height).map(|y| row(y) + "\n").collect()
    }

    #[test]
    fn a_tour_plays_the_same_frames_every_time() {
        let (first, _) = play(Scheme::Violet, Scheme::Onyx);
        let (again, _) = play(Scheme::Violet, Scheme::Onyx);
        assert_eq!(first.len() as u64, SECONDS * FPS);
        assert!(first == again, "the frames differ");
        assert_ne!(
            first[8], first[16],
            "the view moves from one second to the next"
        );
    }

    #[test]
    fn every_key_comes_on_a_frame() {
        for (from, to) in TOURS {
            for (ms, key) in keys(from, to) {
                assert!(ms.is_multiple_of(FRAME_MS), "{key} at {ms}");
                assert!(ms < SECONDS * 1_000, "{key} at {ms}");
            }
        }
    }

    #[test]
    fn the_tour_shows_each_page_and_ends_in_its_theme() {
        let (frames, mut stage) = play(Scheme::Violet, Scheme::Onyx);
        let at = |ms: u64| text(&frames[(ms / FRAME_MS) as usize]);
        assert!(at(6_000).contains(" Now "), "{}", at(6_000));
        assert!(
            at(12_000).contains("Runs › harbor api in slot-2, 14:02"),
            "{}",
            at(12_000)
        );
        assert!(at(16_000).contains(" Runs "), "{}", at(16_000));
        assert!(at(19_000).contains(" Errors "), "{}", at(19_000));
        assert!(at(21_000).contains("Saved by reuse"), "{}", at(21_000));
        assert!(at(29_000).contains(" Now "), "{}", at(29_000));
        assert_eq!(stage.app().theme.scheme, Scheme::Onyx);
        let (_, mut round) = play(Scheme::Onyx, Scheme::Onyx);
        assert_eq!(round.app().theme.scheme, Scheme::Onyx);
    }

    #[test]
    fn the_tour_starts_on_the_story() {
        let mut doc = story();
        doc.fastgate = version();
        assert_eq!(document(0), doc);
    }
}
