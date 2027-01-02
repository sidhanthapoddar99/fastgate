//! Every step of the schema that added columns: a store that ends at it holds what a build of that
//! step writes, reads back in this build, and says nothing of what came later.

use super::*;
use crate::store::{
    ASKED_SCHEMA, BUILDS_SCHEMA, MEANS_SCHEMA, OVERLAP_SCHEMA, REBUILT_SCHEMA, RERUN_CAUSE_SCHEMA,
    SAVED_SCHEMA, SHORT_ID_SCHEMA, STARTER_SCHEMA, UNITS_SCHEMA, WAITS_SCHEMA, WHY_RAN_SCHEMA,
    WIDTHS_SCHEMA, WRITTEN_SCHEMA,
};
use fastgate_base::rerun_cause::{RecipeCause, RerunCause};
use fastgate_base::widths::{Cores, FewThreads, Kind, Saw, Width, Widths};

/// A run that waited, and one change that nobody looked at the queue for.
fn widths() -> Widths {
    let width = |kind, at_ms, threads, queue_saw| Width {
        kind,
        at_ms,
        threads,
        memory_bytes: u64::from(threads) << 30,
        runner_memory_bytes: None,
        service_memory_bytes: None,
        queue_saw,
    };
    let saw = Saw {
        granted: Cores::of(8.0),
        busy: Some(Cores::of(2.75)),
        starting: Some(Cores::of(0.0)),
        others: None,
    };
    Widths {
        entries: vec![
            width(Kind::Waited, 12, 0, Some(saw)),
            width(Kind::Changed, 900, 3, None),
        ],
        left_out: 4,
        container_service: true,
        few_threads: vec![FewThreads {
            from_ms: 1_000,
            until_ms: 66_000,
            threads: 3,
            most: 16,
            idle: Cores::of(12.5),
            free_bytes: 40 << 30,
            test_bytes: 700 << 20,
        }],
    }
}

/// A command that says all that a row can hold.
pub(super) fn told() -> Command {
    let mut c = command("a", NOON);
    c.args = Some(vec!["run".into(), "it's \"x\"".into()]);
    c.wait_kind = Some("memory".into());
    c.edited = Some("Files changed.".into());
    c.grant_bytes = Some(5);
    c.saved_ms = Some(NOON - 9);
    c.started_by = Starter::from_parts(Some("agent"), Some("one".into()), Some("s1".into()));
    c.grant_threads = Some(3);
    c.report = Some("/r.json".into());
    c.uncommitted = Some(2);
    c.widths = Some(widths());
    let mut t = cost("t", Ok(5));
    t.average_bytes = Some(7);
    t.ram_bytes = Some(9);
    t.ram_skipped = Some("ram.budget is full".into());
    t.rebuilt.push(fastgate_base::rebuilt::Rebuilt {
        cause: Some(fastgate_base::rebuilt::Cause::Edit {
            package: "core".into(),
            users: 4,
            content: "0a1b".into(),
        }),
        packages: 5,
        written_bytes: Some(6),
        wall_ms: 7,
        programs: [("api::orders".into(), 123)].into(),
    });
    t.cases = Some(Cases {
        passed: 4,
        overlap: Some(1),
        ..Cases::default()
    });
    t.waits = Waits {
        others: Some(Duration::from_millis(11)),
    };
    t.held = Held {
        queued: Some(Duration::from_millis(13)),
        queued_for: Some("threads".into()),
        room: Some(Duration::from_millis(14)),
    };
    t.why_ran = Some(WhyRan {
        changed: vec!["files".into(), "toolchain".into()],
        name: Some("HOME".into()),
        ..WhyRan::new(WhyRan::CHANGED)
    });
    t.rerun_cause = Some(RerunCause {
        recipes: vec![RecipeCause {
            recipe: "stage".into(),
            changed: vec!["stage/other.txt".into()],
            changed_count: 1,
            opened_dirs: vec!["stage/sub".into()],
            unopened_proven: true,
            build_known: true,
            only_recipe_changed: true,
            watch_complete: true,
            ..Default::default()
        }],
    });
    c.targets.push(t);
    c
}

/// What a store that ends at `step` can hold of [`told`].
pub(super) fn known_at(step: u32) -> Command {
    let mut c = told();
    let lacks = |schema| step < schema;
    if lacks(ASKED_SCHEMA) {
        (c.args, c.wait_kind, c.edited, c.grant_bytes) = (None, None, None, None);
    }
    if lacks(SAVED_SCHEMA) {
        c.saved_ms = None;
    }
    if lacks(STARTER_SCHEMA) {
        c.started_by = Starter::default();
    }
    if lacks(MEANS_SCHEMA) {
        c.grant_threads = None;
        c.targets[0].average_bytes = None;
    }
    if lacks(SHORT_ID_SCHEMA) {
        c.report = None;
    }
    if lacks(UNITS_SCHEMA) {
        c.uncommitted = None;
    }
    if lacks(WIDTHS_SCHEMA) {
        c.widths = None;
    }
    let t = &mut c.targets[0];
    if lacks(OVERLAP_SCHEMA) {
        t.cases = t.cases.map(|cases| Cases {
            overlap: None,
            ..cases
        });
    }
    if lacks(WAITS_SCHEMA) {
        t.waits = Waits::default();
    }
    if lacks(WHY_RAN_SCHEMA) {
        t.why_ran = None;
    }
    if lacks(BUILDS_SCHEMA) {
        t.held = Held::default();
    }
    if lacks(REBUILT_SCHEMA) {
        t.rebuilt.clear();
    }
    if lacks(WRITTEN_SCHEMA) {
        (t.ram_bytes, t.ram_skipped) = (None, None);
    }
    if lacks(RERUN_CAUSE_SCHEMA) {
        t.rerun_cause = None;
    }
    c
}

/// The one command of `reader`, without its short ID, which every reader works out for itself.
fn only(reader: &Reader) -> Command {
    let read = read(reader, NOW, (Listing::all(5), 5)).expect("read");
    let mut found = read.expect("kept").commands.remove(0);
    found.short_id = None;
    found
}

#[test]
fn a_store_and_an_export_of_every_step_say_what_that_step_can_hold() {
    let newest = MIGRATIONS.len() as u32;
    for step in ASKED_SCHEMA - 1..=newest {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let steps = MIGRATIONS.split_at(step as usize).0;
        let mut store = Store::open_at(&path, steps).expect("a store of that step");
        keep(&mut store, &told());
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        assert_eq!(only(&reader), known_at(step), "step {step}");
        let (theirs, unknown) = periods::imported(&periods::dumped(&reader));
        assert_eq!(unknown, [""; 0], "step {step}");
        assert_eq!(only(&theirs), known_at(step), "an export of step {step}");
    }
}
