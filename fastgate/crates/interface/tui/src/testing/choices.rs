//! The choices `fastgate setup` offers on the story's machine of 32 threads and 64 GiB. They are
//! the program's own: `choices.json` holds what it offers, one option a line, and a test of the
//! program compares the two, so the demo and these tests never show a setup that does not exist.

use crate::setup::{Choice, Kind, Lane, Meter, Opt, Part, Row, Sketch};
use serde_json::Value;
use std::sync::LazyLock;

/// Where the story says a pick of setup is saved.
pub(crate) const FILE: &str = "/home/dev/.fastgate/fastgate.yaml";

const OFFERED: &str = include_str!("choices.json");

/// Read once, because every stage of the tests asks for them.
static READ: LazyLock<Vec<Choice>> = LazyLock::new(|| {
    let read: Value = serde_json::from_str(OFFERED).expect("choices.json is JSON");
    list(&read).iter().map(choice).collect()
});

pub(crate) fn all() -> Vec<Choice> {
    READ.clone()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("a list")
}

fn text(value: &Value) -> String {
    value.as_str().expect("a text").to_owned()
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("a number")
}

fn flag(value: &Value) -> bool {
    value.as_bool().expect("a flag")
}

fn choice(from: &Value) -> Choice {
    let place = |name: &str| usize::try_from(number(&from[name])).expect("fits");
    Choice {
        key: text(&from["key"]),
        title: text(&from["title"]),
        short: text(&from["short"]),
        helps: text(&from["helps"]),
        shows: text(&from["shows"]),
        options: list(&from["options"]).iter().map(option).collect(),
        recommended: place("recommended"),
        picked: place("picked"),
        theme: flag(&from["theme"]),
    }
}

fn option(from: &Value) -> Opt {
    Opt {
        label: text(&from["label"]),
        says: text(&from["says"]),
        sketch: from.get("sketch").map(sketch),
        row: from.get("row").map(|row| Row {
            name: text(&row["name"]),
            entry: flag(&row["entry"]),
        }),
        warns: flag(&from["warns"]),
    }
}

fn sketch(from: &Value) -> Sketch {
    if let Some(lines) = from.get("lines") {
        return Sketch::Lines(list(lines).iter().map(text).collect());
    }
    if let Some(lanes) = from.get("chart") {
        return Sketch::Chart(list(lanes).iter().map(lane).collect());
    }
    let meter = &from["meter"];
    Sketch::Meter(Meter {
        marks: meter["marks"]
            .as_array()
            .map(|a| (number(&a[0]), text(&a[1]))),
        filled: number(&meter["filled"]),
        taken: number(&meter["taken"]),
        whole: number(&meter["whole"]),
        filled_is: text(&meter["filled_is"]),
        taken_is: text(&meter["taken_is"]),
        rest_is: text(&meter["rest_is"]),
    })
}

fn lane(from: &Value) -> Lane {
    let part = |part: &Value| Part {
        kind: match part["kind"].as_str() {
            Some("build") => Kind::Build,
            Some("test") => Kind::Test,
            other => panic!("no kind of time: {other:?}"),
        },
        tenths: u32::try_from(number(&part["tenths"])).expect("fits"),
    };
    Lane {
        label: text(&from["label"]),
        parts: list(&from["parts"]).iter().map(part).collect(),
        note: text(&from["note"]),
    }
}
