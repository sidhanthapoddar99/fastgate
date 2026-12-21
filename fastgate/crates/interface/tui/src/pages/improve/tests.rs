//! Improve as a person sees it.

mod honest;
mod more;
mod rules;
mod status;

use crate::testing::{Stage, blank, committed, fresh, story};
use fastgate_status::{
    Commands, ConfigRow, ConfigView, Insight, Part, ProjectInsights, Spread, Status,
};

const FASTGATE: &str = "fastgate-77ab01cd23ef";
const HARBOR: &str = "harbor-3c1d2e4f5a6b";

fn commands(doc: &mut Status) -> &mut Commands {
    match &mut doc.commands {
        Some(Part::Read(commands)) => commands,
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
        Some(Part::Read(stored)) => stored,
        _ => panic!("the story has suggestions"),
    }
}

fn all_stored(doc: &mut Status) -> impl Iterator<Item = &mut Insight> {
    let projects = stored(doc).projects.iter_mut();
    projects.flat_map(|project| &mut project.suggestions)
}

fn set(key: &str, value: &str) -> ConfigRow {
    ConfigRow {
        key: key.into(),
        value: value.into(),
        source: "fastgate.toml:20:1".into(),
        overrides: 0,
    }
}

/// The story, where `fastgate` never reused a pass and another Rust target did so for 38 of 100.
fn reusing() -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    let own = |d: &&mut fastgate_status::TargetDay| d.project == FASTGATE && d.kind == "test";
    for day in c.targets.iter_mut().filter(own) {
        (day.reused, day.saved_ms) = (0, 0);
    }
    let first = c.targets.iter().find(|d| d.project == FASTGATE);
    let mut other = first.expect("a day of fastgate").clone();
    other.kind = "test".into();
    other.target = "cli".into();
    (other.runs, other.reused, other.wall_ms) = (62, 38, 62_000);
    (other.write_bytes, other.write_unknown) = (0, 0);
    other.full = Spread::of(vec![1_000; 62]);
    c.targets.push(other);
    let rows = &mut config(&mut doc).rows;
    rows.push(set("target.cli.runner", "rust"));
    rows.push(set("target.cli.cache-inputs", "declared"));
    doc
}

fn at(doc: &Status, keys: &str, (width, height): (u16, u16)) -> String {
    let mut s = Stage::new(doc.clone());
    s.styled(width, height);
    s.press(keys);
    s.screen(width, height)
}

/// Wide enough that the list beside the detail has its Seen and Evidence columns.
const ROOMY: (u16, u16) = (240, 48);
/// Wide enough that it also has what each saves a day, each with its bar.
const WIDEST: (u16, u16) = (320, 48);

/// The rows of the list, as their cells: the text of its box under the column heads.
fn rows(screen: &str) -> Vec<String> {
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
        let name = format!("{name} {}x{}", size.0, size.1);
        (name, at(doc, "7", size))
    };
    let full = story();
    committed(
        "improve",
        &[
            one(&full, "story", (80, 24)),
            one(&full, "story", (120, 40)),
            one(&full, "story", (160, 48)),
            one(&full, "story", (220, 48)),
            (
                "story at the split 220x48".into(),
                at(&full, "7 end", (220, 48)),
            ),
            one(&reusing(), "a pass to reuse", (80, 24)),
            one(&reusing(), "a pass to reuse", (120, 40)),
            (
                "an unused folder 80x24".into(),
                at(&full, "7 down down", (80, 24)),
            ),
            one(&blank(), "blank", (80, 24)),
            one(&fresh(), "fresh", (80, 24)),
            one(&honest::quiet(), "nothing to suggest", (80, 24)),
        ],
    );
}
