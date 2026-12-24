//! A store of any older step comes to the newest in one go. What it held says the same as before,
//! and the next command says all that this build knows.

use super::columns::{known_at, told};
use super::graph::{beside, ended};
use super::records::full;
use super::*;
use crate::commands::{Beside, GraphBeside, Records, graphs_beside, records};
use crate::store::{ASKED_SCHEMA, BUILDS_SCHEMA, GRAPH_SCHEMA, RECORDS_SCHEMA};

/// Writes all that this build knows of a command with this `id`, as far as the store can hold it.
fn write(store: &mut Store, id: &str) {
    let command = Command {
        id: id.into(),
        ..told()
    };
    let beside = [
        beside("a", Beside::BOTH_RUN, Some(3)),
        ended("b", Beside::ONLY_GRAPH_REUSES, Beside::RED),
    ];
    let ended = Ended {
        command: Some(&command),
        records: Some(&full()),
        beside: &beside,
        ..Ended::default()
    };
    record_ended(store, ended).expect("record");
}

/// The command, its records and its comparisons, without the short ID that each store gives.
fn whole(path: &Path, id: &str) -> (Command, Option<Records>, Option<GraphBeside>) {
    let reader = Reader::open(path, MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5)).expect("read");
    let commands = read.expect("kept").commands;
    let found = commands.into_iter().find(|c| c.id == id);
    let command = Command {
        id: "a".into(),
        short_id: None,
        graph: None,
        ..found.expect("listed")
    };
    let records = records(&reader, id).expect("read").map(|kept| kept.records);
    let beside = graphs_beside(&reader, (0, NOW)).expect("read").remove(id);
    (command, records, beside)
}

#[test]
fn a_store_of_every_step_upgrades_in_one_go() {
    let newest = MIGRATIONS.len() as u32;
    for step in ASKED_SCHEMA - 1..=newest {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let steps = MIGRATIONS.split_at(step as usize).0;
        write(&mut Store::open_at(&path, steps).expect("that step"), "a");
        let before = whole(&path, "a");

        let mut store = open(dir.path());
        assert_eq!(store.schema().expect("schema").written, newest);
        assert_eq!(whole(&path, "a"), before, "step {step}");
        write(&mut store, "b");
        let (command, kept, beside) = whole(&path, "b");
        assert_eq!((command, kept), (told(), Some(full())), "step {step}");
        assert_eq!(beside.map(|b| (b.alone.len(), b.alike.len())), Some((1, 1)));

        let (command, kept, beside) = before;
        assert_eq!(command, known_at(step), "step {step}");
        let holds = |schema| step >= schema;
        let known = holds(RECORDS_SCHEMA).then(|| Records {
            builds: full().builds.filter(|_| holds(BUILDS_SCHEMA)),
            ..full()
        });
        assert_eq!(kept, known, "step {step}");
        assert_eq!(beside.is_some(), holds(GRAPH_SCHEMA), "step {step}");
    }
}
