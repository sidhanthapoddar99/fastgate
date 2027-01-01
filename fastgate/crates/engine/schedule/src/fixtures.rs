//! Plain requests and records for tests. A test changes only the fields it is about.

use crate::model::{
    Ask, Cap, Class, FORMAT, Grant, Kept, Lease, Limits, Priority, Ticket, WaitingPolicy, Who,
};
use crate::request::Request;
use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use std::time::Duration;

fn id(run: &str) -> RunId {
    RunId::new(run).expect("a fixture run ID")
}

/// An ask for exactly `threads` threads.
fn fixed(threads: u32, memory: u64) -> Ask {
    Ask {
        threads_min: threads,
        ..Ask::resources(threads, memory)
    }
}

impl Limits {
    /// Keeps nothing back but `memory_floor` bytes.
    pub fn fixture(memory_floor: u64) -> Self {
        Self {
            reserve_cpu: Amount::Count(0),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(memory_floor),
            disk_floor: Amount::Count(0).into(),
            starve_after: Duration::from_secs(600),
            lends: false,
        }
    }
}

impl Request {
    /// A suite run of project `p` for `threads` fixed threads and `memory` bytes, with no caps.
    pub fn fixture(run: &str, threads: u32, memory: u64) -> Self {
        Self {
            run: id(run),
            project: "p".into(),
            worktree: "/w".into(),
            target: "t".into(),
            class: Class::Suite,
            ask: fixed(threads, memory),
            cap: Cap::default(),
            expected_ms: None,
            pace: None,
            builds: None,
            checkout_cap: Cap::default(),
        }
    }
}

impl Ticket {
    /// What [`Request::fixture`] asks for, waiting since time 0 for process 1.
    pub fn fixture(run: &str, threads: u32, memory: u64) -> Self {
        Self {
            format: FORMAT,
            overlap: None,
            run: id(run),
            who: Who {
                project: "p".into(),
                worktree: "/w".into(),
                target: "t".into(),
                class: Class::Suite,
                priority: Priority::Normal,
                pid: 1,
                pid_start: 1,
                boot_id: None,
                home: None,
                started_by: fastgate_base::starter::Starter::Unknown,
                fastgate: None,
            },
            ask: fixed(threads, memory),
            cap: Cap::default(),
            checkout_cap: Cap::default(),
            bounds: Vec::new(),
            disk: None,
            asked_at_ms: 0,
            seq: 0,
            ledger_root: None,
            registered_tick: 0,
            expected_ms: None,
            pace: None,
            wider_ms: None,
            builds: None,
            policy: WaitingPolicy {
                shared: None,
                kept: Kept {
                    threads: 0,
                    memory: 0,
                    floor: 0,
                },
                starve_after_ms: 600_000,
            },
            parent: None,
            needs: Vec::new(),
        }
    }
}

impl Lease {
    /// `ticket` granted `threads` threads and all the memory it asks for.
    pub fn fixture(ticket: Ticket, threads: u32) -> Self {
        Self {
            grant: Grant {
                start: None,
                reserve: None,
                threads,
                memory: ticket.ask.memory,
                at_ms: 0,
                order: None,
            },
            ticket,
            kept: None,
        }
    }
}
