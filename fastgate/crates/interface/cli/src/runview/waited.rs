//! What the run itself waited for, where no command's time holds the wait: a process that a target
//! left running, and the machine's room to start a command.

use super::rows;
use fastgate_diag::room::Room;
use fastgate_exec::process::left::Left;
use fastgate_exec::process::room;
use serde_json::Value;
use std::cmp::Reverse;

/// The waits a view names. The report holds the others.
const MOST: usize = 3;

/// One line for each of the longest waits. A leftover that a failure of its own tells already is
/// left out.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    let left = rows(doc, "targets").filter_map(|target| {
        let left: Left = serde_json::from_value(target["left_running"].clone()).ok()?;
        let name = target["name"].as_str()?;
        let told = rows(doc, "failures").any(|failure| {
            failure["target"] == name
                && left
                    .case
                    .as_deref()
                    .is_some_and(|case| failure["case"] == case)
        });
        let whose = left.case.as_ref().map(|case| format!("its case `{case}`"));
        let said = left.said(whose.as_deref().unwrap_or("it"));
        (!told).then(|| (left.waited_ms, format!("target `{name}`: {said}")))
    });
    let room = [("target", "targets"), ("recipe", "steps")]
        .into_iter()
        .flat_map(|(kind, table)| rows(doc, table).map(move |row| (kind, row)))
        .filter_map(|(kind, row)| {
            let room: Room = serde_json::from_value(row["start_wait"].clone()).ok()?;
            let name = row["name"].as_str()?;
            Some((
                room.waited_ms,
                format!("{kind} `{name}`: {}", room::said(&room)),
            ))
        });
    let mut waited: Vec<_> = left.chain(room).collect();
    waited.sort_by_key(|(ms, _)| Reverse(*ms));
    let more = waited.len().saturating_sub(MOST);
    let named = waited.iter().take(MOST);
    let mut lines: Vec<_> = named
        .map(|(_, line)| super::verdict::single_line(line))
        .collect();
    if more > 0 {
        let waits = if more == 1 { "wait" } else { "waits" };
        lines.push(format!("… {more} more {waits}; the report names each"));
    }
    lines
}

/// Adds the wait of a worker's own start to `row`, the target or the step it ran, whose report
/// tells only what waited after that.
pub(crate) fn add(row: Option<&mut Value>, before: Option<Room>) {
    let Some((row, before)) = row.zip(before) else {
        return;
    };
    let own = serde_json::from_value::<Room>(row["start_wait"].clone()).ok();
    row["start_wait"] = serde_json::json!(own.into_iter().fold(before, Room::and));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A worker's report cannot hold the wait of its own start, so the run adds it.
    #[test]
    fn the_wait_of_a_workers_start_is_added_to_its_own() {
        let room = |waited_ms, why: &str| Room {
            waited_ms,
            why: why.to_owned(),
        };
        let mut row = json!({"name": "a"});
        add(Some(&mut row), None);
        add(None, Some(room(1, "nobody")));
        assert_eq!(row, json!({"name": "a"}));
        add(Some(&mut row), Some(room(2_000, "memory")));
        add(Some(&mut row), Some(room(3_000, "pressure")));
        assert_eq!(
            row["start_wait"],
            json!({"waited_ms": 5_000, "why": "pressure"})
        );
    }

    #[test]
    fn the_longest_waits_are_named_and_the_others_counted() {
        let target = |n: u64| json!({"name": format!("t{n}"), "start_wait": {"waited_ms": n * 1_000, "why": "memory"}});
        let doc = json!({"targets": (1..=5).map(target).collect::<Vec<_>>()});
        let lines = lines(&doc);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].starts_with("target `t5`: fastgate waited 5.0s for "));
        assert_eq!(lines[3], "… 2 more waits; the report names each");
    }
}
