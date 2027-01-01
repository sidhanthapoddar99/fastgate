//! The looks at what fastgate keeps and at the recorded runs, as if time went by.

use serde_json::{Value, json};
use std::fs;
use std::path::Path;

/// Lets the next command that gives an answer look at what is in `home` again, as on the day after
/// the last look.
pub(crate) fn a_day_later(home: &Path) {
    let path = home.join("cleanup/last-look.json");
    let Ok(text) = fs::read(&path) else { return };
    let mut day: Value = serde_json::from_slice(&text).expect("the last look");
    day["at"] = json!(0);
    // A test sets the last use of a folder back, so only what was old already is known.
    let folders = day["folders"].as_object_mut().expect("folders");
    folders.retain(|_, note| !note["old_since"].is_null());
    for note in folders.values_mut() {
        let since = note["old_since"].as_u64().expect("a time");
        note["old_since"] = json!(since - 86_400_000);
    }
    fs::write(path, day.to_string()).expect("an earlier look");
}

/// Lets the next command that gives an answer look at the recorded runs again, as an hour after the
/// last look.
pub(crate) fn an_hour_later(home: &Path) {
    let path = home.join("cleanup/last-look.json");
    let mut day: Value =
        serde_json::from_slice(&fs::read(&path).expect("a look")).expect("the last look");
    for last in day["findings"]
        .as_object_mut()
        .expect("projects")
        .values_mut()
    {
        *last = json!(last.as_u64().expect("a time") - 3_600_000);
    }
    fs::write(path, day.to_string()).expect("an earlier look");
}
