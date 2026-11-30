//! A tree-less Unknown launch stays ambiguous to the unlocked v1 lease scanner.

use super::{Binding, durable, encode, publish_new, read_small, sync_directory, uncertain};
use crate::model::{Ask, Cap, Class, FORMAT, Grant, Lease, Priority, RunId, Ticket, Who};
use crate::store::{LaunchRecord, Stage, Store};
use fast_gate_diag::Result;
use fast_gate_home::atomic;
use std::path::{Path, PathBuf};

const RUN: &str = "job-queue-v2-upgrade-required";
const NEED: &str = "job-queue-v2";

pub(super) fn run() -> RunId {
    RunId::new(RUN).expect("reserved run ID")
}

pub(super) struct Fence {
    launch: PathBuf,
    lease: PathBuf,
    launch_bytes: Vec<u8>,
    lease_bytes: Vec<u8>,
}

impl Fence {
    pub(super) fn new(store: &Store, binding: &Binding) -> Result<Self> {
        let id = run();
        let launch = store.launch_path(&id);
        let lease = store.lease_path(&id);
        let mut record = LaunchRecord::admitted();
        record.stage = Stage::Unknown;
        // The regular lease writer adds the current boot ID. This fence must survive reboot.
        let launch_bytes = encode(&launch, &record)?;
        let lease_bytes = encode(&lease, &sentinel(id, binding))?;
        Ok(Self {
            launch,
            lease,
            launch_bytes,
            lease_bytes,
        })
    }

    pub(super) fn complete(&self) -> Result<bool> {
        if !matches_bytes(&self.lease, &self.lease_bytes)? {
            return Ok(false);
        }
        if !matches_bytes(&self.launch, &self.launch_bytes)? {
            return Err(uncertain(
                "the legacy activation lease is missing its matching launch",
            ));
        }
        Ok(true)
    }

    pub(super) fn verify(&self) -> Result<()> {
        if self.complete()? {
            Ok(())
        } else {
            Err(uncertain(
                "the legacy activation fence is missing or changed",
            ))
        }
    }

    pub(super) fn publish_launch(&self) -> Result<()> {
        // Legacy admission has proved there is no lease at this name. A launch record
        // left by an interrupted publication has no authority without the lease.
        if read_small(&self.lease)?.is_some() {
            return Err(uncertain("the legacy activation name already has a lease"));
        }
        durable(
            &self.launch,
            atomic::write(&self.launch, &self.launch_bytes)?,
        )
    }

    pub(super) fn publish_lease(&self) -> Result<()> {
        publish_new(&self.lease, &self.lease_bytes)
    }

    pub(super) fn flush(&self) -> Result<()> {
        sync_directory(self.lease.parent().expect("a lease has a parent"))
    }
}

fn matches_bytes(path: &Path, expected: &[u8]) -> Result<bool> {
    Ok(read_small(path)?.as_deref() == Some(expected))
}

fn sentinel(run: RunId, binding: &Binding) -> Lease {
    Lease {
        ticket: Ticket {
            format: FORMAT,
            run,
            who: Who {
                project: "job-queue-activation".into(),
                worktree: PathBuf::new(),
                target: binding.nonce.clone(),
                class: Class::Edit,
                priority: Priority::Normal,
                pid: 0,
                pid_start: 0,
                boot_id: None,
            },
            ask: Ask {
                threads_min: 0,
                threads_max: 0,
                memory_request: None,
                memory: 0,
                temp: None,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            checkout_cap: Cap::default(),
            bounds: Vec::new(),
            disk: None,
            asked_at_ms: 0,
            seq: 0,
            ledger_root: None,
            output_bindings: Default::default(),
            registered_tick: None,
            deadline_tick: None,
            policy: None,
            parent: None,
            needs: vec![NEED.into()],
        },
        grant: Grant {
            threads: 0,
            memory: 0,
            at_ms: 0,
            order: None,
        },
        kept: None,
    }
}
