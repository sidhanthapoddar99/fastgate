//! Shared encoding and durable writes for queue records.

use crate::model::{RunId, Ticket};
use crate::schedule::HoldBy;
use crate::store::{io, read_small};
use fastgate_diag::Result;
#[cfg(target_os = "linux")]
use fastgate_store::atomic::{self, Written};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;
use std::path::Path;

/// What a hold or a cancel names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    Run(RunId),
    /// A project ID, already checked to be a safe file name.
    Project(String),
}

/// The holds in place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Holds {
    pub runs: BTreeSet<RunId>,
    pub projects: BTreeSet<String>,
}

impl Holds {
    pub(crate) fn for_ticket(&self, ticket: &Ticket) -> Option<HoldBy> {
        if self.runs.contains(&ticket.run) {
            Some(HoldBy::Run)
        } else {
            self.projects
                .contains(&ticket.who.project)
                .then_some(HoldBy::Project)
        }
    }
}

pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_small(path)?
        .map(|bytes| {
            serde_json::from_slice(&bytes).map_err(|error| io(path, "read", &error.into()))
        })
        .transpose()
}

pub(crate) fn encode(path: &Path, record: &impl Serialize, verb: &str) -> Result<Vec<u8>> {
    serde_json::to_vec(record).map_err(|e| io(path, verb, &e.into()))
}

#[cfg(target_os = "linux")]
pub(crate) fn publish_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let (created, written) = atomic::create_new(path, bytes)?;
    if !created {
        return Err(io(
            path,
            "created",
            &std::io::ErrorKind::AlreadyExists.into(),
        ));
    }
    durable(path, written)
}

#[cfg(target_os = "linux")]
pub(crate) fn durable(path: &Path, written: Written) -> Result<()> {
    match written {
        Written::Durable => Ok(()),
        Written::DurabilityUnknown(e) => Err(io(path, "made durable", &e)),
    }
}
