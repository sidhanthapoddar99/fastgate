//! The launch phase's move table, checked complete against its variants and moves, and every v5
//! fixture moved through each move its phase allows and written back.

use super::{AttachedTree, LaunchMove, LaunchPhase};
use crate::scope::SliceOwnership;
use crate::store::{LaunchRecord, Stage};
use fastgate_exec::isolation::handle::Handle;
use std::path::{Path, PathBuf};

const SUPERVISOR: (u32, u64) = (4_194_305, 123_456);

/// Every phase by name. The match has no catch-all, so a new variant fails to compile here until it
/// has a name, and then fails [`the_move_table_names_every_phase_and_move`] until it has rows.
fn phase_name(phase: &LaunchPhase) -> &'static str {
    match phase {
        LaunchPhase::Admitted { .. } => "admitted",
        LaunchPhase::Launching => "launching",
        LaunchPhase::UnitRecorded(_) => "unit-recorded",
        LaunchPhase::Started { .. } => "started",
        LaunchPhase::Ended { .. } => "ended",
        LaunchPhase::Unknown { .. } => "unknown",
    }
}

const PHASES: [&str; 6] = [
    "admitted",
    "launching",
    "unit-recorded",
    "started",
    "ended",
    "unknown",
];

/// Every move by name, with no catch-all for the same reason.
fn move_name(step: &LaunchMove) -> &'static str {
    match step {
        LaunchMove::MarkLaunching { .. } => "mark-launching",
        LaunchMove::ConfirmUnit { .. } => "confirm-unit",
        LaunchMove::Attach {
            tree: AttachedTree::Slice(_),
            ..
        } => "attach-slice",
        LaunchMove::Attach {
            tree: AttachedTree::Group,
            ..
        } => "attach-group",
        LaunchMove::Attach {
            tree: AttachedTree::Unit(_),
            ..
        } => "attach-unit",
        LaunchMove::End => "end",
        LaunchMove::FinishUnstarted => "finish-unstarted",
    }
}

fn slice_dir() -> PathBuf {
    PathBuf::from("/sys/fs/cgroup/user.slice/app-qfixture00000.slice")
}

fn owned() -> SliceOwnership {
    SliceOwnership::Owned {
        device: 0,
        inode: 4242,
        invocation: "0123456789abcdef0123456789abcdef".into(),
    }
}

fn moves() -> Vec<LaunchMove> {
    vec![
        LaunchMove::MarkLaunching {
            ack: "fixture+abc.ack".into(),
        },
        LaunchMove::ConfirmUnit {
            slice: "app-qfixture00000.slice".into(),
            dir: slice_dir(),
            scope: "lfixture00000.scope".into(),
            ownership: SliceOwnership::submitting("fixture+abc.ack"),
        },
        LaunchMove::Attach {
            supervisor: SUPERVISOR,
            tree: AttachedTree::Slice(owned()),
        },
        LaunchMove::Attach {
            supervisor: SUPERVISOR,
            tree: AttachedTree::Group,
        },
        LaunchMove::Attach {
            supervisor: SUPERVISOR,
            tree: AttachedTree::Unit(kept()),
        },
        LaunchMove::End,
        LaunchMove::FinishUnstarted,
    ]
}

/// A unit a record keeps whole, as a backend with no flat fields of its own names it. Any handle
/// serves the move table; a process group is the one every platform has.
fn kept() -> Handle {
    Handle::Group {
        leader: fastgate_base::process::Identity {
            pid: SUPERVISOR.0,
            birth: fastgate_base::process::Birth::Windows { creation: 7 },
        },
    }
}

fn record(stage: Stage, edit: impl FnOnce(&mut LaunchRecord)) -> LaunchRecord {
    let mut record = LaunchRecord::admitted();
    record.stage = stage;
    record.boot_id = Some("0123456789abcdef0123456789abcdef".into());
    record.registered = Some(7);
    edit(&mut record);
    record
}

fn with_slice(record: &mut LaunchRecord) {
    record.slice = Some("app-qfixture00000.slice".into());
    record.slice_dir = Some(slice_dir());
    record.scope = Some("lfixture00000.scope".into());
    record.slice_ownership = SliceOwnership::submitting("fixture+abc.ack");
}

/// One record per row of the table: the phase it reads as, a label, and the moves it allows.
fn rows() -> Vec<(&'static str, LaunchRecord, [bool; 7])> {
    //                                    mark   confirm attach-s attach-g attach-u end   finish
    vec![
        (
            "admitted",
            record(Stage::Admitted, |_| {}),
            [true, false, false, false, false, true, true],
        ),
        (
            "launching",
            record(Stage::Launching, |r| r.ack = Some("fixture+abc.ack".into())),
            [false, true, false, true, true, true, true],
        ),
        (
            "unit-recorded slice",
            record(Stage::Launching, with_slice),
            [false, true, true, false, false, true, true],
        ),
        (
            "unit-recorded group",
            record(Stage::Launching, |r| r.group = Some(SUPERVISOR)),
            [false, false, false, true, false, true, true],
        ),
        (
            "started with a supervisor",
            record(Stage::Running, |r| {
                with_slice(r);
                r.supervisor = Some(SUPERVISOR);
            }),
            [false, false, false, false, false, true, false],
        ),
        (
            "started with no supervisor",
            record(Stage::Running, with_slice),
            [false, false, false, false, false, true, true],
        ),
        (
            "started group with a supervisor",
            record(Stage::Running, |r| {
                r.group = Some(SUPERVISOR);
                r.supervisor = Some(SUPERVISOR);
            }),
            [false, false, false, false, false, true, false],
        ),
        (
            "started group with no supervisor",
            record(Stage::Running, |r| r.group = Some(SUPERVISOR)),
            [false, false, false, false, false, true, true],
        ),
        (
            "started naming no unit",
            record(Stage::Running, |r| r.supervisor = Some(SUPERVISOR)),
            [false, false, false, false, false, true, false],
        ),
        (
            "started naming nothing",
            record(Stage::Running, |_| {}),
            [false, false, false, false, false, true, true],
        ),
        (
            "admitted naming a slice",
            record(Stage::Admitted, with_slice),
            [true, false, false, false, false, true, true],
        ),
        (
            "admitted naming a group",
            record(Stage::Admitted, |r| r.group = Some(SUPERVISOR)),
            [true, false, false, false, false, true, true],
        ),
        (
            "ended",
            record(Stage::Ended, with_slice),
            [false, false, false, false, false, true, true],
        ),
        (
            "ended naming a group",
            record(Stage::Ended, |r| r.group = Some(SUPERVISOR)),
            [false, false, false, false, false, true, true],
        ),
        (
            "ended naming no unit",
            record(Stage::Ended, |_| {}),
            [false, false, false, false, false, true, true],
        ),
        (
            "unknown",
            record(Stage::Unknown, |_| {}),
            [false, false, false, false, false, true, true],
        ),
        (
            "unknown naming a slice",
            record(Stage::Unknown, with_slice),
            [false, false, false, false, false, true, true],
        ),
        (
            "started with a kept unit",
            record(Stage::Running, |r| {
                r.unit = Some(kept());
                r.supervisor = Some(SUPERVISOR);
            }),
            [false, false, false, false, false, true, false],
        ),
        (
            "unknown naming a group",
            record(Stage::Unknown, |r| r.group = Some(SUPERVISOR)),
            [false, false, false, false, false, true, true],
        ),
    ]
}

/// A phase with what it names: the kind of unit, and for a started launch whether it names its
/// launcher, because the moves a phase allows may differ by both.
fn shape(phase: &LaunchPhase) -> String {
    let unit = match phase.unit() {
        None => "none",
        Some(Handle::Slice { .. }) => "slice",
        Some(Handle::Group { .. }) => "group",
        // The test backend's handle, where the build has one.
        Some(_) => "fake",
    };
    match phase {
        LaunchPhase::Started { supervisor, .. } => {
            format!(
                "started/{unit}/{}",
                if supervisor.is_some() {
                    "launcher"
                } else {
                    "none"
                }
            )
        }
        _ => format!("{}/{unit}", phase_name(phase)),
    }
}

/// Every shape a record can read as. A launch still launching that names no unit is the
/// `launching` phase itself, and one that names a unit is `unit-recorded`.
const SHAPES: [&str; 16] = [
    "admitted/none",
    "admitted/slice",
    "admitted/group",
    "launching/none",
    "unit-recorded/slice",
    "unit-recorded/group",
    "started/none/none",
    "started/none/launcher",
    "started/slice/none",
    "started/slice/launcher",
    "started/group/none",
    "started/group/launcher",
    "ended/none",
    "ended/slice",
    "ended/group",
    "unknown/none",
];

/// What a legal move leads to from `before`: marking a launch that already names a unit reads as
/// that unit recorded.
fn expected_after(before: &LaunchRecord, step: &LaunchMove) -> &'static str {
    match step {
        LaunchMove::MarkLaunching { .. } if LaunchPhase::read(before).unit().is_some() => {
            "unit-recorded"
        }
        LaunchMove::MarkLaunching { .. } => "launching",
        LaunchMove::ConfirmUnit { .. } => "unit-recorded",
        LaunchMove::Attach { .. } => "started",
        LaunchMove::End | LaunchMove::FinishUnstarted => "ended",
    }
}

#[test]
fn the_move_table_names_every_phase_and_move() {
    let rows = rows();
    for phase in PHASES {
        assert!(
            rows.iter()
                .any(|(_, record, _)| phase_name(&LaunchPhase::read(record)) == phase),
            "the table has no row for {phase}"
        );
    }
    let shapes: std::collections::BTreeSet<String> = rows
        .iter()
        .map(|(_, record, _)| shape(&LaunchPhase::read(record)))
        .collect();
    for wanted in SHAPES.iter().chain(&["unknown/slice", "unknown/group"]) {
        assert!(
            shapes.contains(*wanted),
            "the table has no row for {wanted}"
        );
    }
    let names: Vec<_> = moves().iter().map(move_name).collect();
    assert_eq!(
        names,
        [
            "mark-launching",
            "confirm-unit",
            "attach-slice",
            "attach-group",
            "attach-unit",
            "end",
            "finish-unstarted"
        ],
        "the table's columns are every move"
    );
}

#[test]
fn every_move_is_allowed_exactly_where_the_table_says() {
    for (label, before, allowed) in rows() {
        for (step, allowed) in moves().into_iter().zip(allowed) {
            let name = move_name(&step);
            let after_name = expected_after(&before, &step);
            let mut after = before.clone();
            match after.advance(step) {
                Ok(()) => {
                    assert!(allowed, "{label} took {name}");
                    assert_eq!(
                        phase_name(&LaunchPhase::read(&after)),
                        after_name,
                        "{label} after {name}"
                    );
                }
                Err(illegal) => {
                    assert!(!allowed, "{label} refused {name}: {illegal}");
                    assert_eq!(after, before, "a refused move leaves {label} unchanged");
                }
            }
        }
    }
}

#[test]
fn a_finished_unstarted_launch_names_no_unit_and_an_attached_group_is_its_launcher() {
    let mut record = record(Stage::Launching, with_slice);
    record.advance(LaunchMove::FinishUnstarted).expect("legal");
    assert_eq!(
        LaunchPhase::read(&record),
        LaunchPhase::Ended { unit: None }
    );
    assert!(record.slice_ownership.unverified() && record.scope.is_none());

    let mut record = self::record(Stage::Launching, |r| r.ack = Some("a.ack".into()));
    record
        .advance(LaunchMove::Attach {
            supervisor: SUPERVISOR,
            tree: AttachedTree::Group,
        })
        .expect("legal");
    let phase = LaunchPhase::read(&record);
    assert_eq!(phase.supervisor().map(|who| who.pid), Some(SUPERVISOR.0));
    assert!(matches!(
        phase.unit(),
        Some(Handle::Group { leader }) if leader.pid == SUPERVISOR.0
    ));
}

/// A launcher that made its run's unit attaches it whole: the record names the unit, and its
/// supervisor is the unit's holder with the birth the unit gives, not one read from its fields.
#[test]
fn an_attached_unit_is_kept_whole_and_names_its_holder() {
    let mut record = self::record(Stage::Launching, |r| r.ack = Some("a.ack".into()));
    record
        .advance(LaunchMove::Attach {
            supervisor: SUPERVISOR,
            tree: AttachedTree::Unit(kept()),
        })
        .expect("legal");
    assert_eq!(record.group, None, "no flat group is written");
    let phase = LaunchPhase::read(&record);
    assert_eq!(phase.unit(), Some(&kept()));
    let again: LaunchRecord =
        serde_json::from_slice(&written(&record)).expect("a kept unit reads back");
    assert_eq!(LaunchPhase::read(&again), phase);
    let mut unattached = self::record(Stage::Launching, with_slice);
    assert!(
        unattached
            .advance(LaunchMove::Attach {
                supervisor: SUPERVISOR,
                tree: AttachedTree::Unit(kept()),
            })
            .is_err(),
        "a record naming a slice takes no kept unit"
    );
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/launch-v5")
}

fn read(name: &str) -> (Vec<u8>, LaunchRecord) {
    let bytes = std::fs::read(fixtures().join(name)).expect("the fixture");
    let record = serde_json::from_slice(&bytes).expect("a v5 launch record");
    (bytes, record)
}

fn written(record: &LaunchRecord) -> Vec<u8> {
    crate::records::encode(Path::new("fixture.run"), record, "written").expect("encodes")
}

#[test]
fn every_v5_record_moves_through_each_legal_move_and_writes_back() {
    let mut names: Vec<_> = std::fs::read_dir(fixtures())
        .expect("the fixtures")
        .map(|entry| entry.expect("an entry").file_name())
        .filter(|name| name.to_string_lossy().ends_with(".run"))
        .collect();
    names.sort();
    assert!(names.len() >= 15, "the fixture set is there");
    for name in names {
        let name = name.to_string_lossy().into_owned();
        let (_, record) = read(&name);
        for step in moves() {
            let label = move_name(&step);
            let mut moved = record.clone();
            if moved.advance(step).is_err() {
                assert_eq!(moved, record, "{name}: a refused {label} changed it");
                continue;
            }
            let bytes = written(&moved);
            let again: LaunchRecord = serde_json::from_slice(&bytes).expect("reads back");
            assert_eq!(again, moved, "{name} after {label} reads back");
            assert_eq!(
                LaunchPhase::read(&again),
                LaunchPhase::read(&moved),
                "{name} after {label} keeps its phase"
            );
        }
    }
}

/// The starter's and launcher's moves turn one fixture's bytes into the next one's exactly.
#[test]
fn the_launch_moves_write_the_next_fixtures_bytes() {
    let dir = PathBuf::from(
        "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/app-qfixture00000.slice",
    );
    let confirm = |ownership| LaunchMove::ConfirmUnit {
        slice: "app-qfixture00000.slice".into(),
        dir: dir.clone(),
        scope: "lfixture00000.scope".into(),
        ownership,
    };
    let chain = [
        (
            "03-launching-claimed.run",
            confirm(SliceOwnership::submitting("fixture+abc.ack")),
            "04-launching-submitting.run",
        ),
        (
            "04-launching-submitting.run",
            confirm(SliceOwnership::Created {
                claim: fastgate_exec::isolation::ownership::description("fixture+abc.ack"),
            }),
            "05-launching-created.run",
        ),
        (
            "05-launching-created.run",
            LaunchMove::Attach {
                supervisor: SUPERVISOR,
                tree: AttachedTree::Slice(owned()),
            },
            "06-running-owned.run",
        ),
        (
            "06-running-owned.run",
            LaunchMove::End,
            "09-ended-owned.run",
        ),
    ];
    for (from, step, to) in chain {
        let (_, mut record) = read(from);
        record.advance(step).expect("a legal move");
        let (expected, _) = read(to);
        assert_eq!(
            String::from_utf8_lossy(&written(&record)),
            String::from_utf8_lossy(&expected),
            "{from} moved is {to}"
        );
    }
}
