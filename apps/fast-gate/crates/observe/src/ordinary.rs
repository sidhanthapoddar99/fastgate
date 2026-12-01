//! Fingerprints the inputs of a command running in the ordinary checkout.

use crate::{InputKind, Presence, Unkeyable, forbidden, trace::Access};
use rustix::fs::{CWD, Mode, OFlags, openat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

mod fingerprint;
use fingerprint::{Snapshot, capture};

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct InputStamp {
    path: PathBuf,
    kind: InputKind,
    digest: [u8; 32],
}

impl InputStamp {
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
                let after = capture(&self.root, &path, kind)
                    .map_err(|_| refusal("a traced input could not be rechecked"))?;
                if before != after {
                    return Err(refusal("a traced input changed while the command ran"));
                }
                Ok(InputStamp {
                    path,
                    kind,
                    digest: after.digest,
                })
            })
            .collect()
    }
}

/// Sample one input from a declared set using the same fingerprint as the ordinary recorder.
/// The inventory resolves the project root once before it samples its paths.
pub fn declared_input(root: &Path, path: PathBuf, kind: InputKind) -> io::Result<InputStamp> {
    let digest = capture(root, &path, kind)?.digest;
    Ok(InputStamp { path, kind, digest })
}

pub fn inputs_match(root: &Path, inputs: &[InputStamp], until: Instant) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    !inputs.is_empty()
        && inputs.iter().all(|input| {
            Instant::now() < until
                && capture(&root, &root.join(&input.path), input.kind)
                    .is_ok_and(|current| current.digest == input.digest)
        })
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
