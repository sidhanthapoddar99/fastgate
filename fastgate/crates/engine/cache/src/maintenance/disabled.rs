//! A mismatch leaves a marker that keeps its target's results out of reuse.

use super::{ORDINARY, digest, fs, fs::Folder};
use crate::maintenance::Disable;
use fastgate_base::fs::{atomic, regular};
use fastgate_store::CacheShare;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

const LIMIT: usize = 16 << 10;

#[derive(Deserialize, Serialize)]
struct Reason<'a> {
    name: Option<String>,
    reason: std::borrow::Cow<'a, str>,
}

fn target_hash(target: &str) -> String {
    fastgate_base::hex::encode(Sha256::digest(target.as_bytes()))
}

/// The caller owns the cache directory's exclusive lock.
pub(crate) fn record_disable_locked(
    path: &Path,
    name: Option<&str>,
    reason: &str,
) -> io::Result<()> {
    if regular::open(path).map_err(read_error)?.is_some() {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Reason {
        name: name.map(str::to_owned),
        reason: reason.into(),
    })?;
    require_durable(
        atomic::create_new(path, &bytes)
            .map_err(io::Error::other)?
            .1,
    )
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
