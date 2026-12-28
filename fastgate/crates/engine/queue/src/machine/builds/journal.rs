//! A cache stays outside the ready namespace until its pin, payload, and record are published.
//! Retirement also leaves the ready namespace before any deletion. Interrupted stages with an
//! ownership record can be resumed under their pin. Others are kept and charged.

use super::{Store, disk, tree, writer_retired};
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Creating,
    Retiring,
}

fn stage(path: &Path) -> Option<(State, &str)> {
    let mut parts = path.file_name()?.to_str()?.strip_prefix('.')?.split('.');
    let state = match parts.next()? {
        "creating" => State::Creating,
        "retiring" => State::Retiring,
        _ => return None,
    };
    let key = parts.next()?;
    let nonce = parts.next()?;
    if key.is_empty() || nonce.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((state, key))
}

pub(super) fn pending(path: &Path) -> bool {
    stage(path).is_some()
}

pub(super) fn retiring(path: &Path) -> Option<&str> {
    stage(path)
        .filter(|(state, _)| *state == State::Retiring)
        .map(|(_, key)| key)
}

/// Detach before the first compiler starts so even a killed run can never publish a partial load.
pub(super) fn temporary(path: &Path, pin: &disk::CachePin) -> io::Result<PathBuf> {
    let mut bucket = tree::Bucket::open(path)?;
    disk::verify_pin(&bucket, pin)?;
    let name = retirement_name(path)?;
    bucket.rename(std::ffi::OsStr::new(&name))?;
    Ok(path.with_file_name(name).join(disk::PAYLOAD))
}

pub(super) fn finish(path: &Path, pin: &disk::CachePin, entry: &super::Entry) -> io::Result<()> {
    let bucket = tree::Bucket::open(path)?;
    disk::verify_pin(&bucket, pin)?;
    remove(bucket, pin, entry, State::Retiring)
}

pub(super) fn create_stage(bucket: &Path) -> io::Result<PathBuf> {
    let parent = bucket
        .parent()
        .ok_or_else(|| io::Error::other("cache has no catalog"))?;
    let prefix = format!(".creating.{}.", key(bucket)?);
    // A TempDir destructor would do a path-based recursive delete on failure.
    let stage = tempfile::Builder::new()
        .prefix(&prefix)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)?
        .keep();
    Ok(stage)
}

pub(super) fn retirement_name(bucket: &Path) -> io::Result<String> {
    Ok(format!(
        ".retiring.{}.{}-{}",
        key(bucket)?,
        std::process::id(),
        fastgate_base::time::now_ms()
    ))
}

fn key(bucket: &Path) -> io::Result<&str> {
    bucket
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("cache has no usable name"))
}

pub(super) fn recover(store: &Store, path: &Path, boot: &str) -> io::Result<()> {
    let (stage, key) = stage(path).ok_or_else(|| io::Error::other("unknown cache stage"))?;
    let pin = disk::pin(path)?;
    let bucket = tree::Bucket::open(path)?;
    disk::verify_pin(&bucket, &pin)?;
    let record = disk::record_at(&bucket, key, boot)?;
    if !writer_retired(store, &record) {
        return Err(io::Error::other(
            "interrupted RAM cache has no writer retirement proof",
        ));
    }
    remove(bucket, &pin, &record, stage)
}

fn remove(
    bucket: tree::Bucket,
    pin: &disk::CachePin,
    record: &super::Entry,
    stage: State,
) -> io::Result<()> {
    match tree::Target::open(&bucket, record.payload) {
        Ok(target) => {
            let _cargo = target.lock_cargo()?;
            target.allocated()?;
            target.remove(&bucket)?;
        }
        Err(error) if stage == State::Retiring && error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    disk::finish_stage(bucket, pin)
}
