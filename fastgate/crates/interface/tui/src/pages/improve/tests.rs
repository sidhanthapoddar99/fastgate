//! Improve as a person sees it.

mod gaps;
mod reuse;
mod rows;
mod status;
mod warnings;

use crate::testing::{Stage, blank, committed, fresh, story};
use fastgate_status::{Commands, ConfigView, Part, ProjectInsights, Status};

const FASTGATE: &str = "fastgate-77ab01cd23ef";
const HARBOR: &str = "harbor-3c1d2e4f5a6b";
/// Wide enough that every column stands beside the detail.
const ROOMY: (u16, u16) = (240, 48);

fn commands(doc: &mut Status) -> &mut Commands {
    match &mut doc.commands {
        Part::Read(commands) => commands,
        _ => panic!("the story has commands"),
    }
}

fn config(doc: &mut Status) -> &mut ConfigView {
    match &mut doc.config {
        Part::Read(config) => config,
        _ => panic!("the story has a config"),
    }
}

fn stored(doc: &mut Status) -> &mut ProjectInsights {
    match &mut doc.insights {
        Part::Read(stored) => stored,
        _ => panic!("the story has suggestions"),
    }
}

/// The page in fastgate, or in the project that the keys open.
fn on(doc: &Status, keys: &str) -> Stage {
    let mut stage = Stage::new(doc.clone());
    stage.styled(ROOMY.0, ROOMY.1);
    stage.within("8", "fastgate", keys);
    stage
}

fn at(doc: &Status, keys: &str) -> String {
    on(doc, keys).screen(ROOMY.0, ROOMY.1)
}

/// The page in `project` with the row marked whose text holds `what`.
fn marked(doc: &Status, project: &str, what: &str) -> Stage {
    let mut stage = on(doc, &format!(">{project}"));
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    let row = rows.iter().position(|row| row.contains(what));
    for _ in 0..row.unwrap_or_else(|| panic!("no row says {what}: {screen}")) {
        stage.press("down");
    }
    stage
}

/// The rows of the list without the sign of their status, which [`signed`] has.
fn rows(screen: &str) -> Vec<String> {
    let rows = signed(screen).into_iter();
    rows.map(|row| {
        let row = row.trim_start_matches(['▸', '!', '✓', '–', '?', ' ']);
        let tag = ["warning ", "ignored "]
            .iter()
            .find_map(|tag| row.strip_prefix(tag));
        tag.unwrap_or(row).trim_start().to_owned()
    })
    .collect()
}

/// The rows of the list, as their cells: the text of its box under the column heads.
fn signed(screen: &str) -> Vec<String> {
    let mut lines = screen.lines().skip_while(|l| !l.contains(" SUGGESTION "));
    lines.next();
    // The menu's box, then the list's.
    let inside = |l: &str| l.split('│').nth(3).map(str::to_owned);
    let rows = lines.map_while(inside).take_while(|l| !l.trim().is_empty());
    rows.map(|l| l.trim().trim_start_matches(['▌', ' ']).to_owned())
        .collect()
}

/// The text of each column of boxes, its lines joined, so words that wrap read as one line.
fn said(screen: &str) -> String {
    let mut columns: Vec<Vec<&str>> = Vec::new();
    for line in screen.lines() {
        for (at, part) in line.split('│').enumerate() {
            if columns.len() <= at {
                columns.push(Vec::new());
            }
            columns[at].push(part);
        }
    }
    let joined = columns.iter().map(|parts| {
        let words = parts.iter().flat_map(|part| part.split_whitespace());
        words.collect::<Vec<_>>().join(" ")
    });
    joined.collect::<Vec<_>>().join("\n")
}

#[test]
fn the_screens_are_as_committed() {
    let one = |doc: &Status, name: &str, size: (u16, u16)| {
        let mut stage = Stage::new(doc.clone());
        stage.styled(size.0, size.1);
        stage.press("8 >fastgate");
        let screen = stage.screen(size.0, size.1);
        (format!("{name} {}x{}", size.0, size.1), screen)
    };
    let full = story();
    let reading = {
        let mut stage = Stage::new(full.clone());
        stage.slow_analysis = true;
        stage.press("8 >fastgate");
        stage.screen(120, 40)
    };
    committed(
        "improve",
        &[
            one(&full, "story", (80, 24)),
            one(&full, "story", (120, 40)),
            one(&full, "story", (190, 60)),
            ("while the runs are read 120x40".into(), reading),
            one(&blank(), "blank", (80, 24)),
            one(&fresh(), "fresh", (80, 24)),
        ],
    );
}
