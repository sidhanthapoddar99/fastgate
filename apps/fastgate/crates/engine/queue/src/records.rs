//! Shared encoding and durable writes for queue records.

use crate::store::{io, read_small};
#[cfg(target_os = "linux")]
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::Result;
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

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
