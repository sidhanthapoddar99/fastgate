//! Shared encoding and durable writes for queue records.

use super::io;
use fastgate_diag::Result;
use fastgate_store::atomic::{self, Written};
use serde::Serialize;
use std::path::Path;

pub(super) fn encode(path: &Path, record: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(record).map_err(|e| io(path, "encoded", &e.into()))
}

pub(super) fn publish_new(path: &Path, bytes: &[u8]) -> Result<()> {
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

pub(super) fn durable(path: &Path, written: Written) -> Result<()> {
    match written {
        Written::Durable => Ok(()),
        Written::DurabilityUnknown(e) => Err(io(path, "made durable", &e)),
    }
}
