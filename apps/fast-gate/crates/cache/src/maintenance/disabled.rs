//! A mismatch survives until an operator clears its exact marker.

use super::{ORDINARY, digest, fs, fs::Folder};
use fast_gate_home::{CacheShare, atomic, regular};
use rustix::fs::{AtFlags, FlockOperation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::io;
use std::path::{Path, PathBuf};

const LIMIT: usize = 16 << 10;

#[derive(Serialize)]
pub struct Disable {
    pub kind: &'static str,
    pub name: Option<String>,
    pub selector: String,
    pub disabled_at_unix_ms: i64,
    pub reason: String,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Enable {
    Cleared { disabled: Disable },
    Absent,
    Ambiguous,
}

#[derive(Deserialize, Serialize)]
struct Reason<'a> {
    name: Option<String>,
    reason: std::borrow::Cow<'a, str>,
}

fn target_hash(target: &str) -> String {
    crate::ordinary::hex(&Sha256::digest(target.as_bytes()))
}

pub(crate) fn target_marker(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!("disabled-{}", target_hash(target)))
}

pub fn record_disable(path: &Path, name: Option<&str>, reason: &str) -> io::Result<()> {
    record_disable_checked(path, name, reason, |_| Ok(()))
}

pub(crate) fn record_disable_checked(
    path: &Path,
    name: Option<&str>,
    reason: &str,
    check: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let folder = Folder::open(folder)?.ok_or(io::ErrorKind::NotFound)?;
    folder.lock(FlockOperation::LockExclusive)?;
    let path = folder
        .path()
        .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    check(&path)?;
    if regular::open(&path).map_err(read_error)?.is_some() {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Reason {
        name: name.map(str::to_owned),
        reason: reason.into(),
    })?;
    require_durable(
        atomic::create_new(&path, &bytes)
            .map_err(io::Error::other)?
            .1,
    )
}

fn reset_path(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    Ok(path.with_file_name(format!("reset-{name}")))
}

/// A tool starts a new comparison scope after enable, so existing credit stays in the old scope.
pub fn reset_generation(path: &Path) -> io::Result<Option<Vec<u8>>> {
    regular::read(&reset_path(path)?, LIMIT).map_err(read_error)
}

pub(super) fn list(cache: Option<&Folder>) -> io::Result<Vec<Disable>> {
    let Some(cache) = cache else {
        return Ok(Vec::new());
    };
    let ordinary = ordinary(cache)?;
    let mut disabled = Vec::new();
    for (dir, target) in [(Some(cache), false), (ordinary.as_ref(), true)] {
        let Some(dir) = dir else { continue };
        for name in fs::entries(dir)? {
            let name = name?;
            if let Ok(name) = name.to_str()
                && let Some(entry) = read(dir, name, target)?
            {
                disabled.push(entry);
            }
        }
    }
    disabled.sort_by(|a, b| a.selector.cmp(&b.selector));
    Ok(disabled)
}

fn ordinary(cache: &Folder) -> io::Result<Option<Folder>> {
    Ok(match cache.child(CacheShare::Results.name())? {
        Some(results) => results.child(ORDINARY)?,
        None => None,
    })
}

fn read(dir: &Folder, name: &str, target: bool) -> io::Result<Option<Disable>> {
    let label = if target {
        name.strip_prefix("disabled-").filter(|hash| digest(hash))
    } else {
        name.strip_prefix("warm-")
            .and_then(|name| name.strip_suffix("-disabled"))
            .filter(|name| !name.is_empty())
    };
    let Some(label) = label else { return Ok(None) };
    let Some(file) = regular::open(&dir.path().join(name)).map_err(read_error)? else {
        return Ok(None);
    };
    let stat = rustix::fs::fstat(&file)?;
    let bytes = regular::read_from(file, LIMIT).map_err(read_error)?;
    let saved = serde_json::from_slice::<Reason>(&bytes).ok();
    let (kind, name, selector, description) = if target {
        target_description(saved.as_ref(), label)
    } else {
        (
            "tool",
            Some(label.to_owned()),
            format!("tool:{label}"),
            "warm result disagreed with the cold result",
        )
    };
    let (secs, nanos) = fs::modified(&stat);
    Ok(Some(Disable {
        kind,
        name,
        selector,
        disabled_at_unix_ms: secs.saturating_mul(1000).saturating_add(nanos / 1_000_000),
        reason: saved.map_or_else(|| description.into(), |saved| saved.reason.into_owned()),
    }))
}

fn target_description(
    saved: Option<&Reason>,
    label: &str,
) -> (&'static str, Option<String>, String, &'static str) {
    let name = saved
        .and_then(|saved| saved.name.as_ref())
        .filter(|name| target_hash(name) == label)
        .cloned();
    let selector = name.as_ref().map_or_else(
        || format!("marker:{label}"),
        |name| format!("target:{name}"),
    );
    ("target", name, selector, "sampled verdict disagreed")
}

pub(super) fn enable(cache: Option<&Folder>, request: &str) -> io::Result<Enable> {
    let Some(cache) = cache else {
        return Ok(Enable::Absent);
    };
    let ordinary = ordinary(cache)?;
    // Lock both namespaces when a bare name may resolve to either one.
    cache.lock(FlockOperation::LockExclusive)?;
    if let Some(dir) = &ordinary {
        dir.lock(FlockOperation::LockExclusive)?;
    }
    let (target, tool) = candidates(request);
    let target = match (ordinary.as_ref(), target) {
        (Some(dir), Some(name)) => read(dir, &name, true)?.map(|entry| (dir, name, entry)),
        _ => None,
    };
    let tool = match tool {
        Some(name) => read(cache, &name, false)?.map(|entry| (cache, name, entry)),
        None => None,
    };
    match (target, tool) {
        (Some(_), Some(_)) => Ok(Enable::Ambiguous),
        (Some((dir, name, disabled)), None) | (None, Some((dir, name, disabled))) => {
            let path = dir.path().join(&name);
            let random = tempfile::Builder::new().tempfile_in(dir.path())?;
            require_durable(
                atomic::write(
                    &reset_path(&path)?,
                    random
                        .path()
                        .file_name()
                        .ok_or(io::ErrorKind::InvalidInput)?
                        .as_encoded_bytes(),
                )
                .map_err(io::Error::other)?,
            )?;
            let name = CString::new(name).map_err(io::Error::other)?;
            if !fs::unlink(dir, &name, AtFlags::empty())? {
                return Ok(Enable::Absent);
            }
            rustix::fs::fsync(dir)?;
            Ok(Enable::Cleared { disabled })
        }
        (None, None) => Ok(Enable::Absent),
    }
}

fn candidates(request: &str) -> (Option<String>, Option<String>) {
    let target = |name: &str| Some(format!("disabled-{}", target_hash(name)));
    let tool = |name: &str| {
        let name = name.strip_prefix("warm-").unwrap_or(name);
        (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .then(|| format!("warm-{name}-disabled"))
    };
    match request.split_once(':') {
        Some(("marker", hash)) if digest(hash) => (Some(format!("disabled-{hash}")), None),
        Some(("target", name)) => (target(name), None),
        Some(("tool", name)) => (None, tool(name)),
        Some(_) => (None, None),
        None => (target(request), tool(request)),
    }
}

fn read_error(error: regular::Refused) -> io::Error {
    io::Error::other(format!(
        "disable or reset record could not be read: {error:?}"
    ))
}

fn require_durable(written: atomic::Written) -> io::Result<()> {
    match written {
        atomic::Written::Durable => Ok(()),
        atomic::Written::DurabilityUnknown(error) => Err(error),
    }
}
