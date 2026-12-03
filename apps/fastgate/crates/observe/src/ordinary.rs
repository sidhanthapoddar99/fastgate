//! Fingerprints the inputs of a command running in the ordinary checkout.

use crate::{InputKind, Presence, Unkeyable, forbidden, trace::Access};
use rustix::fs::{CWD, Mode, OFlags, openat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

mod fingerprint;
use fingerprint::{Memo, Snapshot, capture, capture_at, capture_with_memo};
mod recheck;
pub use recheck::{
    compare_inputs, inputs_match, refresh_inputs, refresh_inputs_at, verify_inputs_at,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InputStamp {
    path: PathBuf,
    kind: InputKind,
    digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memo: Option<Memo>,
}

impl InputStamp {
    pub fn key(&self) -> (&Path, InputKind) {
        (&self.path, self.kind)
    }

    /// The input fingerprint, independent of the optional stat memo used to compute it.
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub fn same_revision(&self, other: &Self) -> bool {
        self.memo == other.memo
    }

    /// Keep checkout paths relative so a pass can be checked in the consuming worktree.
    pub fn relative_to(mut self, root: &Path) -> Self {
        if let Ok(relative) = self.path.strip_prefix(root) {
            self.path = relative.to_owned();
        }
        self
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn identity(&self) -> (PathBuf, InputKind) {
        (self.path.clone(), self.kind)
    }
}

impl PartialEq for InputStamp {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for InputStamp {}

impl PartialOrd for InputStamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for InputStamp {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.key(), self.digest).cmp(&(other.key(), other.digest))
    }
}

pub(crate) struct Observing {
    root: PathBuf,
    started: SystemTime,
    samples: BTreeMap<(PathBuf, InputKind), Snapshot>,
    fault: Option<&'static str>,
}

impl Observing {
    pub(crate) fn new(root: PathBuf) -> Self {
        let (root, fault) = match root.canonicalize() {
            Ok(root) => (root, None),
            Err(_) => (root, Some("the traced project root could not be resolved")),
        };
        Self {
            root,
            started: SystemTime::now(),
            samples: BTreeMap::new(),
            fault,
        }
    }

    pub(crate) fn access(&mut self, access: &Access) {
        if self.fault.is_some() || ignored(&access.path) {
            return;
        }
        if forbidden(&access.path) || access.resolved.as_deref().is_some_and(forbidden) {
            self.fault = Some("a private path was looked up");
            return;
        }
        if access.presence == Presence::Unknown {
            self.fault = Some("the tracer saw a lookup with an unsupported result");
            return;
        }
        self.sample(&access.path, access.kind, access.presence, 0);
        if let Some(path) = &access.resolved
            && path != &access.path
        {
            self.sample(path, access.kind, access.presence, 0);
        }
    }

    fn sample(&mut self, path: &Path, kind: InputKind, presence: Presence, depth: usize) {
        if self.samples.contains_key(&(path.to_owned(), kind)) {
            return;
        }
        if self.samples.len() >= 100_000 {
            self.fault = Some("the trace exceeded the input limit");
            return;
        }
        let Ok(snapshot) = capture(&self.root, path, kind) else {
            self.fault = Some("a traced input could not be fingerprinted");
            return;
        };
        if snapshot.presence != presence || snapshot.changed_since(self.started) {
            self.fault = Some("a traced input changed while the command ran");
            return;
        }
        if snapshot.presence == Presence::Present && kind == InputKind::Executable {
            if depth == 5 {
                self.fault = Some("the executable interpreter chain exceeded its limit");
                return;
            }
            match crate::executable::ordinary_interpreter(path) {
                Ok(Some(interpreter)) => {
                    self.sample(&interpreter, kind, Presence::Present, depth + 1);
                }
                Ok(None) => {}
                Err(_) => self.fault = Some("an executable interpreter could not be identified"),
            }
        }
        self.samples.insert((path.to_owned(), kind), snapshot);
    }

    pub(crate) fn finish(self, until: Instant) -> Result<Vec<InputStamp>, Unkeyable> {
        if let Some(why) = self.fault {
            return Err(refusal(why));
        }
        self.samples
            .into_iter()
            .map(|((path, kind), before)| {
                crate::probe::remaining(until).map_err(|_| Unkeyable::FinalizationTimedOut)?;
                let after = capture_with_memo(&self.root, &path, kind, before.hint())
                    .map_err(|_| refusal("a traced input could not be rechecked"))?;
                if !before.same_input(&after) {
                    return Err(refusal("a traced input changed while the command ran"));
                }
                Ok(after.stamp(path, kind))
            })
            .collect()
    }
}

/// Sample one input from a declared set using the same fingerprint as the ordinary recorder.
/// The inventory resolves the project root once before it samples its paths.
pub fn declared_input(root: &Path, path: PathBuf, kind: InputKind) -> io::Result<InputStamp> {
    recheck_input(root, path, kind, None)
}

/// Key a verified store link by both its raw text and its resolved metadata.
pub fn declared_live_link(root: &Path, path: PathBuf, resolved: &Path) -> io::Result<InputStamp> {
    if forbidden(&path) || forbidden(resolved) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let text = fs::read_link(&path)?;
    let digest = fingerprint::link_metadata(root, &path, resolved)?;
    let mut hash = Sha256::new();
    hash.update(b"declared live link\0");
    hash.update(digest);
    hash.update(text.as_os_str().as_encoded_bytes());
    Ok(InputStamp {
        path,
        kind: InputKind::Metadata,
        digest: hash.finalize().into(),
        memo: None,
    })
}

/// Retain the evidence from a declared store scan that pinned each link and proved absence.
/// A declared lookup compares this stamp with the next scan's evidence.
pub fn declared_dangling_link(
    path: PathBuf,
    links: &[(PathBuf, PathBuf)],
    first_missing: &Path,
    target: &Path,
) -> io::Result<InputStamp> {
    if !path.is_absolute() || forbidden(&path) || links.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut hash = Sha256::new();
    hash.update(b"declared dangling link\0");
    hash.update(links.len().to_le_bytes());
    for name in links
        .iter()
        .flat_map(|(link, text)| [link.as_path(), text.as_path()])
        .chain([first_missing, target])
    {
        let bytes = name.as_os_str().as_encoded_bytes();
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    Ok(InputStamp {
        path,
        kind: InputKind::Metadata,
        digest: hash.finalize().into(),
        memo: None,
    })
}

/// Fingerprint a directory whose name and metadata came from a verified directory handle.
pub fn directory_input(path: PathBuf, metadata: &Metadata) -> io::Result<InputStamp> {
    if !path.is_absolute() || forbidden(&path) || !metadata.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let digest = fingerprint::directory_digest(&path, metadata);
    Ok(InputStamp {
        path,
        kind: InputKind::Metadata,
        digest,
        memo: None,
    })
}

/// Reuse a prior content digest only for the same input and matching kernel revision.
pub fn recheck_input(
    root: &Path,
    path: PathBuf,
    kind: InputKind,
    prior: Option<&InputStamp>,
) -> io::Result<InputStamp> {
    recheck_input_at(root, path, kind, prior, SystemTime::now())
}

fn recheck_input_at(
    root: &Path,
    path: PathBuf,
    kind: InputKind,
    prior: Option<&InputStamp>,
    now: SystemTime,
) -> io::Result<InputStamp> {
    let expected = path.strip_prefix(root).unwrap_or(&path);
    let hint = prior
        .filter(|input| input.kind == kind && (input.path == expected || input.path == path))
        .and_then(|input| input.memo.as_ref().map(|memo| (memo, input.digest)));
    capture_at(root, &path, kind, hint, now).map(|checked| checked.stamp(path, kind))
}

pub(crate) fn ignored(path: &Path) -> bool {
    // Per-process runtime information, randomness and socket activity are outside the key.
    path.starts_with("/proc/self")
        || path.starts_with("/proc/thread-self")
        || path.strip_prefix("/proc").is_ok_and(|tail| {
            tail.iter()
                .next()
                .is_some_and(|name| name.as_encoded_bytes().iter().all(u8::is_ascii_digit))
        })
        || matches!(
            path.to_str(),
            Some("/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" | "/etc/hostname")
        )
}

pub(crate) fn refusal(why: &str) -> Unkeyable {
    Unkeyable::UnsupportedOperation(why.into())
}
