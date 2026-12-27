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
    time::SystemTime,
};

mod fingerprint;
pub use fingerprint::compiled::{ResolvedCompiled, WatchedEntry, resolve_compiled_links};
pub use fingerprint::matches_blob;
use fingerprint::{Memo, Revision, capture_at};
mod recheck;
#[cfg(test)]
pub(crate) use recheck::compare_inputs;
pub use recheck::verify_inputs_at;
pub(crate) use recheck::{label, verify_input, verify_shared};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    Content,
    /// A declared native input whose bytes matter even when installed outside the checkout.
    NativeContent,
    /// A file of the project that a command names or that is one of its scripts, by its bytes.
    Named,
    Executable,
    /// A compiled or build-script file (or absent path) stamped directly from the build record.
    CompiledBytes,
    /// A watched folder stamped as a whole tree (names, kinds, symlinks, and file bytes).
    CompiledDir,
    /// One symlink hop on the way to a compiled file or watched folder, keyed by its target text.
    CompiledLink,
    /// A build checked read access without taking the contents.
    CompiledReadable,
    Metadata,
}

impl InputKind {
    /// The kind's name as a pass's key holds it, the same as its `Debug` form.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Content => "Content",
            Self::NativeContent => "NativeContent",
            Self::Named => "Named",
            Self::Executable => "Executable",
            Self::CompiledBytes => "CompiledBytes",
            Self::CompiledDir => "CompiledDir",
            Self::CompiledReadable => "CompiledReadable",
            Self::CompiledLink => "CompiledLink",
            Self::Metadata => "Metadata",
        }
    }

    pub fn is_compiled(self) -> bool {
        matches!(
            self,
            Self::CompiledBytes | Self::CompiledDir | Self::CompiledLink | Self::CompiledReadable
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
    /// The entry at the path when it was stamped, with the file behind a listed link. Compared only
    /// between two looks of one run and never stored. An absent path observes nothing, so a change
    /// beside it is not a change to it.
    #[serde(skip)]
    observed: Vec<Revision>,
}

/// An [`InputStamp`] with its intra-run filesystem observations preserved for coordinator-to-worker
/// handoff. Never written to the verdict store.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InputStampHandoff {
    stamp: InputStamp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    observed: Vec<Revision>,
}

impl InputStamp {
    pub fn to_handoff(&self) -> InputStampHandoff {
        InputStampHandoff {
            stamp: self.clone(),
            observed: self.observed.clone(),
        }
    }

    pub fn from_handoff(handoff: InputStampHandoff) -> Self {
        Self {
            observed: handoff.observed,
            ..handoff.stamp
        }
    }
    pub fn key(&self) -> (&Path, InputKind) {
        (&self.path, self.kind)
    }

    /// A listed file above a nested project has leading parent components.
    /// Resolve those against the real project root so the watch and the
    /// checkout inventory recognize the same file without following links.
    pub fn path_from(&self, mut root: &Path) -> PathBuf {
        let mut path = self.path.as_path();
        while let Ok(rest) = path.strip_prefix("..")
            && let Some(parent) = root.parent()
        {
            root = parent;
            path = rest;
        }
        root.join(path)
    }

    /// The input fingerprint, independent of the optional stat memo used to compute it.
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// A missing path has a stamp too, but it had no file whose content could change.
    pub(crate) fn had_content(&self) -> bool {
        match self.kind {
            InputKind::Content | InputKind::NativeContent | InputKind::Named => {
                self.digest != fingerprint::missing_digest()
            }
            InputKind::CompiledBytes => self.digest != fingerprint::compiled::file_digest(None),
            _ => false,
        }
    }

    /// Keep failed lookups for rechecking within a run. Across sessions a missing
    /// candidate in an agent's folder adds nothing to the programs actually found.
    pub(crate) fn absent_in_session(&self, root: &Path) -> bool {
        self.kind == InputKind::Metadata
            && self
                .path
                .parent()
                .is_some_and(|dir| fastgate_base::search_path::agent_folder(root, dir))
            && self.digest == fingerprint::missing_digest()
    }

    /// Whether both looks of one run met the same entry on disk, with the same times and size.
    pub fn same_observation(&self, other: &Self) -> bool {
        self.observed == other.observed
    }

    /// Whether the observed file's change or modification time is at or after `boundary`
    /// (`(unix_secs, subsec_nanos)`).
    pub(crate) fn changed_since(&self, boundary: (i64, i64)) -> bool {
        self.observed.iter().any(|rev| rev.changed_since(boundary))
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
            InputKind::Metadata => 4,
            InputKind::CompiledBytes => 7,
            InputKind::CompiledDir => 8,
            InputKind::CompiledLink => 9,
            InputKind::Named => 10,
            InputKind::CompiledReadable => 11,
        };
        hash.update([kind]);
        hash.update(self.digest);
        hash.update([u8::try_from(self.observed.len()).expect("one entry and one behind it")]);
        for rev in &self.observed {
            rev.feed_verdict_state(hash);
        }
    }

    /// The stamp of a file whose content the checkout's index already stands for.
    pub(crate) fn listed(
        (path, kind): (PathBuf, InputKind),
        digest: [u8; 32],
        revision: Vec<[u64; 8]>,
    ) -> Self {
        Self {
            path,
            kind,
            digest,
            memo: None,
            observed: revision.into_iter().map(Revision::from_numbers).collect(),
        }
    }

    /// The stamp of a file's content as someone wrote it down, with nothing that spares a read.
    pub fn of_content(path: PathBuf, digest: [u8; 32]) -> Self {
        Self::listed((path, InputKind::Content), digest, Vec::new())
    }

    /// The same stamp under another spelling of its path.
    pub(crate) fn at(self, path: PathBuf) -> Self {
        Self { path, ..self }
    }

    /// The same content at the same revision.
    pub fn same_file(&self, other: &Self) -> bool {
        (self.digest, &self.memo) == (other.digest, &other.memo)
    }

    /// Whether the stamp can save reading the same file again.
    pub fn vouches(&self) -> bool {
        self.memo.is_some()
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
            observed: Vec::new(),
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
            observed: Vec::new(),
        };
        Ok((stamp, look.entries))
    }

    /// Checks a build's read-access answer again before storing it.
    pub fn compiled_readable(root: &Path, path: &Path, answer: bool) -> io::Result<Self> {
        let stamp = declared_input(root, path.to_owned(), InputKind::CompiledReadable)?;
        if stamp.digest != fingerprint::readable_digest(answer) {
            return Err(io::Error::other("read access changed during the build"));
        }
        Ok(stamp)
    }

    /// Stamps one symlink hop on the way to a compiled input by its own path and raw target text.
    pub fn compiled_link(path: PathBuf, target: &std::ffi::OsStr) -> Self {
        Self {
            path,
            kind: InputKind::CompiledLink,
            digest: fingerprint::compiled::compiled_link_digest(target),
            memo: None,
            observed: Vec::new(),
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

/// Reuse a prior content digest only for the same input and matching kernel revision.
pub fn recheck_input(
    root: &Path,
    path: PathBuf,
    kind: InputKind,
    prior: Option<&InputStamp>,
) -> io::Result<InputStamp> {
    #[cfg(test)]
    return recheck_input_at(root, path, kind, prior, crate::files::tests::now());
    #[cfg(not(test))]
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

#[cfg(test)]
mod tests {
    use super::InputKind;

    /// A pass's key holds each input's kind by its name, which was once its `Debug` form, so a
    /// name that differs from it loses every stored pass.
    #[test]
    fn every_kind_is_named_as_its_debug_form() {
        let kinds = [
            InputKind::Content,
            InputKind::NativeContent,
            InputKind::Named,
            InputKind::Executable,
            InputKind::CompiledBytes,
            InputKind::CompiledDir,
            InputKind::CompiledLink,
            InputKind::CompiledReadable,
            InputKind::Metadata,
        ];
        for kind in kinds {
            // A kind added later has no arm here until it joins the list above.
            match kind {
                InputKind::Content
                | InputKind::NativeContent
                | InputKind::Named
                | InputKind::Executable
                | InputKind::CompiledBytes
                | InputKind::CompiledDir
                | InputKind::CompiledLink
                | InputKind::CompiledReadable
                | InputKind::Metadata => {}
            }
            assert_eq!(kind.name(), format!("{kind:?}"));
        }
    }
}
