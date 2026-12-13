//! Fingerprints declared input paths for a passing result.

use fastgate_base::forbidden;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

mod fingerprint;
pub use fingerprint::compiled::{ResolvedCompiled, WatchedEntry, resolve_compiled_links};
use fingerprint::{Memo, Revision, capture_at};
mod recheck;
pub(crate) use recheck::verify_shared;
pub use recheck::{
    compare_inputs, inputs_match, refresh_inputs, refresh_inputs_at, verify_inputs_at,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    Content,
    /// A declared native input whose bytes matter even when installed outside the checkout.
    NativeContent,
    Executable,
    FileBytes,
    /// A compiled or build-script file (or absent path) stamped directly from the build record.
    CompiledBytes,
    /// A watched folder stamped as a whole tree (names, kinds, symlinks, and file bytes).
    CompiledDir,
    /// One symlink hop on the way to a compiled file or watched folder, keyed by its target text.
    CompiledLink,
    Metadata,
    DirectoryListing,
    WorkingDirectory,
}

impl InputKind {
    pub fn is_compiled(self) -> bool {
        matches!(
            self,
            Self::CompiledBytes | Self::CompiledDir | Self::CompiledLink
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InputStamp {
    path: PathBuf,
    kind: InputKind,
    digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memo: Option<Memo>,
    /// The entry at the path when it was stamped, compared only between two looks of one run and
    /// never stored. An absent path observes nothing, so a change beside it is not a change to it.
    #[serde(skip)]
    observation: Option<Revision>,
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

    pub(crate) fn same_observation(&self, other: &Self) -> bool {
        self.observation == other.observation
    }

    /// Whether the observed file's change or modification time is at or after `boundary`
    /// (`(unix_secs, subsec_nanos)`).
    pub(crate) fn changed_since(&self, boundary: (i64, i64)) -> bool {
        self.observation
            .as_ref()
            .is_some_and(|rev| rev.changed_since(boundary))
    }

    /// Feeds everything compared between two looks of one run — path, kind, content digest, and
    /// filesystem observation — into `hash`.
    pub(crate) fn feed_verdict_state(&self, hash: &mut Sha256) {
        let path = self.path.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        let kind: u8 = match self.kind {
            InputKind::Content => 0,
            InputKind::NativeContent => 1,
            InputKind::Executable => 2,
            InputKind::FileBytes => 3,
            InputKind::Metadata => 4,
            InputKind::DirectoryListing => 5,
            InputKind::WorkingDirectory => 6,
            InputKind::CompiledBytes => 7,
            InputKind::CompiledDir => 8,
            InputKind::CompiledLink => 9,
        };
        hash.update([kind]);
        hash.update(self.digest);
        match &self.observation {
            None => hash.update([0]),
            Some(rev) => {
                hash.update([1]);
                rev.feed_verdict_state(hash);
            }
        }
    }

    /// Keep checkout paths relative so a pass can be checked in the consuming worktree.
    pub fn relative_to(mut self, root: &Path) -> Self {
        if let Ok(relative) = self.path.strip_prefix(root) {
            self.path = relative.to_owned();
        }
        self
    }

    /// Stamps the compiled or build-script file at `path` as it is now, its absence included, and
    /// returns the hash of its bytes, so the caller can refuse a file that is not the one its
    /// build read.
    pub fn compiled_file(path: PathBuf) -> io::Result<(Self, Option<[u8; 32]>)> {
        let (bytes, memo) = fingerprint::compiled::read_file(&path, SystemTime::now())?;
        let stamp = Self {
            path,
            kind: InputKind::CompiledBytes,
            digest: fingerprint::compiled::file_digest(bytes.as_ref()),
            memo,
            observation: None,
        };
        Ok((stamp, bytes))
    }

    /// Stamps the watched folder at `path` as it is now, and lists what it holds by path below
    /// it, so the caller can refuse a folder that is not the one its build read.
    pub fn compiled_dir(
        root: &Path,
        path: PathBuf,
    ) -> Result<(Self, BTreeMap<PathBuf, WatchedEntry>), String> {
        let look = fingerprint::compiled::read_dir(root, &path, SystemTime::now())?;
        let stamp = Self {
            path,
            kind: InputKind::CompiledDir,
            digest: look.digest,
            memo: look.memo,
            observation: None,
        };
        Ok((stamp, look.entries))
    }

    /// Stamps one symlink hop on the way to a compiled input by its own path and raw target text.
    pub fn compiled_link(path: PathBuf, target: &std::ffi::OsStr) -> Self {
        Self {
            path,
            kind: InputKind::CompiledLink,
            digest: fingerprint::compiled::compiled_link_digest(target),
            memo: None,
            observation: None,
        }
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

/// Sample one input from a declared set using the ordinary content or metadata fingerprint.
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
        observation: None,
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
        observation: None,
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
        observation: None,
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
