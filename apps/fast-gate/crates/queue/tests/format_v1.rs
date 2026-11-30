//! Format 1 of the queue's files, pinned. Every version on a machine shares `queue/v1/`, so a
//! change to what this version writes must be a deliberate one, and what a later version writes
//! must still read: its new fields are ignored, and an enum value this version does not know reads
//! as the most cautious one it does.

use fast_gate_queue::model::{
    Ask, Cap, Class, Grant, Kept, Lease, LockMode, Priority, RunId, Slot, Ticket, Who,
};
use fast_gate_queue::store::{LaunchRecord, Stage};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/v1")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("the fixture");
    serde_json::from_str(&text).expect("JSON")
}

fn ask() -> Ask {
    let mut ask = Ask {
        threads_min: 2,
        threads_max: 8,
        memory_request: None,
        memory: 4 << 30,
        temp: None,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    let pool = Slot {
        count: 2,
        capacity: 50,
        per_thread: true,
    };
    ask.slots.insert("db:pg-a".into(), pool);
    ask.locks.insert("schema".into(), LockMode::Shared);
    ask
}

fn lease() -> Lease {
    Lease {
        ticket: Ticket {
            format: 1,
            run: RunId::new("19c8f0-3039-0").expect("id"),
            who: Who {
                project: "studio-1a2b".into(),
                worktree: PathBuf::from("/w/slot-2"),
                target: "vector".into(),
                class: Class::Suite,
                priority: Priority::Landing,
                pid: 4242,
                pid_start: 99,
                boot_id: None,
            },
            ask: ask(),
            cap: Cap {
                threads: Some(12),
                memory: None,
                ..Cap::default()
            },
            checkout_cap: Cap::default(),
            bounds: vec![PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice")],
            disk: None,
            asked_at_ms: 1_000,
            seq: 0,
            ledger_root: None,
            output_bindings: Default::default(),
            registered_tick: None,
            deadline_tick: None,
            policy: None,
            parent: None,
            needs: Vec::new(),
        },
        grant: Grant {
            threads: 6,
            memory: 4 << 30,
            at_ms: 2_000,
            order: None,
        },
        kept: Some(Kept {
            threads: 8,
            memory: 24 << 30,
            floor: 3 << 29,
        }),
    }
}

#[test]
fn a_lease_is_written_as_format_1_says() {
    let written = serde_json::to_value(lease()).expect("serializes");
    if std::env::var_os("FGQ_PRINT_FIXTURE").is_some() {
        println!("{}", serde_json::to_string_pretty(&written).expect("text"));
    }
    assert_eq!(written, fixture("lease.json"));
}

#[test]
fn a_launch_record_is_written_as_format_1_says() {
    let mut record = LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.slice = Some("app-fastgate_r.slice".into());
    record.slice_dir = Some(PathBuf::from(
        "/sys/fs/cgroup/app.slice/app-fastgate_r.slice",
    ));
    record.scope = Some("app-fastgate_r.scope".into());
    let written = serde_json::to_value(&record).expect("serializes");
    if std::env::var_os("FGQ_PRINT_FIXTURE").is_some() {
        println!("{}", serde_json::to_string_pretty(&written).expect("text"));
    }
    assert_eq!(written, fixture("launch.json"));
}

#[test]
fn a_lease_a_later_version_wrote_reads_with_cautious_values() {
    let mut later = fixture("lease.json");
    later["who"]["class"] = "sweep".into();
    later["who"]["priority"] = "urgent".into();
    later["ask"]["locks"]["schema"] = "intent".into();
    later["ask"]["slots"]["db:pg-a"]["weight"] = 3.into();
    later["grant"]["gpu"] = 1.into();
    later["affinity"] = "numa0".into();
    let mut older = later.clone();
    older.as_object_mut().expect("an object").remove("kept");
    let read: Lease = serde_json::from_value(older).expect("an older lease reads");
    assert_eq!(read.kept, None);
    let read: Lease = serde_json::from_value(later).expect("still reads");
    assert_eq!(read.ticket.who.class, Class::Suite, "never the edit lane");
    assert_eq!(read.ticket.who.priority, Priority::Normal, "passes no one");
    assert_eq!(
        read.ticket.ask.locks["schema"],
        LockMode::Exclusive,
        "shares with no one"
    );
    assert_eq!(read.grant.threads, 6);
    let mut record = fixture("launch.json");
    record["stage"] = "draining".into();
    record["cpu_set"] = "0-3".into();
    let read: LaunchRecord = serde_json::from_value(record).expect("still reads");
    assert_eq!(read.stage, Stage::Unknown);
}
