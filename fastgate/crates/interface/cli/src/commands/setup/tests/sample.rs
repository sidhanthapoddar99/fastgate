//! The live view's tests and its demo show setup's choices from a file, because the view's crate
//! cannot ask this one. The file is written here from the choices themselves, and compared.

use super::super::choices::Machine;
use super::{located, read};
use fastgate_tui::setup::{Choice, Kind, Lane, Opt, Sketch};
use serde_json::{Value, json};

/// The machine of the view's story.
const STORY: Machine = Machine {
    cleans_builds: true,
    ram_builds: true,
    ram_gib: Some(8),
    ram_most_gib: Some(16),
    threads: Some(32),
    disk: Some((32 << 30, "/dev/shm")),
    room_gib: Some(32),
    memory_bytes: Some(64 << 30),
    used_gib: Some(20),
    ci: false,
    reserve_cpu: None,
};

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tui/src/testing/choices.json"
);

fn lane(lane: &Lane) -> Value {
    let kind = |kind| match kind {
        Kind::Build => "build",
        Kind::Test => "test",
    };
    let parts = lane.parts.iter();
    let parts: Vec<Value> = parts
        .map(|p| json!({ "kind": kind(p.kind), "tenths": p.tenths }))
        .collect();
    json!({ "label": lane.label, "parts": parts, "note": lane.note })
}

fn sketch(sketch: &Sketch) -> Value {
    match sketch {
        Sketch::Lines(lines) => json!({ "lines": lines }),
        Sketch::Chart(lanes) => json!({ "chart": lanes.iter().map(lane).collect::<Vec<_>>() }),
        Sketch::Meter(m) => json!({ "meter": {
            "marks":m.marks,"filled": m.filled, "taken": m.taken, "whole": m.whole,
            "filled_is": m.filled_is, "taken_is": m.taken_is, "rest_is": m.rest_is,
        } }),
    }
}

fn option(option: &Opt) -> Value {
    let mut out = json!({ "label": option.label, "says": option.says, "warns": option.warns });
    if let Some(row) = &option.row {
        out["row"] = json!({ "name": row.name, "entry": row.entry });
    }
    if let Some(drawn) = &option.sketch {
        out["sketch"] = sketch(drawn);
    }
    out
}

/// The choice with one option a line, so a change of one shows as one line.
fn written(choice: &Choice) -> String {
    let head = json!({
        "key": choice.key, "title": choice.title, "short": choice.short, "helps": choice.helps,
        "shows": choice.shows, "recommended": choice.recommended, "picked": choice.picked,
        "theme": choice.theme,
    })
    .to_string();
    let options: Vec<String> = choice
        .options
        .iter()
        .map(|o| option(o).to_string())
        .collect();
    let head = head.trim_end_matches('}');
    format!("{head},\"options\":[\n{}\n]}}", options.join(",\n"))
}

#[test]
fn the_view_s_sample_is_what_setup_offers() {
    let dir = tempfile::tempdir().expect("temp");
    let (_, _, form, _) = read(&located(dir.path()), &STORY);
    let choices: Vec<String> = form.choices.iter().map(written).collect();
    let now = format!("[\n{}\n]\n", choices.join(",\n"));
    if std::env::var_os("FASTGATE_WRITE_SCREENS").is_some() {
        std::fs::write(FILE, &now).expect("write the sample");
    }
    let kept = std::fs::read_to_string(FILE).unwrap_or_default();
    assert!(
        kept == now,
        "setup's choices changed; run this test with FASTGATE_WRITE_SCREENS=1 to rewrite {FILE}"
    );
}
