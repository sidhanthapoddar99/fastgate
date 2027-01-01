//! What fastgate notes of one Cargo build folder, kept in fastgate's home and never in the project:
//! which whole builds the folder holds, and what a target's doctests took there. Beside those
//! folders a project keeps a file for each group that needs its own slots, across checkouts.
//!
//! The notes of a build folder sit in a folder of the home named by the build folder's canonical
//! path, so a checkout that moved finds none. The build folder holds a generation token, made once
//! in the stale-build guard's folder, and each note begins with the token it was written under. A
//! note whose token is not the build folder's is no note, so `cargo clean`, which removes the
//! token with the build, ends every note of that build. Each note is a hint for speed alone.

use fastgate_run::{contract::RunCtx, language::Folder};
use fastgate_workspace::config::Loaded;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The file in a build folder's guard folder that holds the build folder's generation token.
const TOKEN: &str = "generation";
/// The file in a build folder's notes folder that says which build folder they are of, so the
/// home's pruning can find the notes whose build is gone.
const OF: &str = "build";
const OWN_SLOTS: &str = "own-slots";
const DAY_MS: u64 = 86_400_000;

/// A note to save on recovery, or no borrowing for this group.
pub type Slots<'a> = &'a (dyn Fn(&RunCtx<'_>) -> fastgate_diag::Result<Option<SlotNote>> + Sync);

/// A scheduling hint for one whole group, across builds and checkouts.
pub struct SlotNote {
    path: PathBuf,
    settings: [u8; 32],
}

impl SlotNote {
    pub fn new(share: &Path, loaded: &Loaded, group: &str) -> Self {
        let key = fastgate_base::hex::encode(Sha256::digest(group.as_bytes()));
        let mut settings = Sha256::new();
        settings.update(loaded.counted(group).unwrap_or_default());
        // The pass key omits limits that affect scheduling.
        for name in loaded.config.execution_names(group) {
            if let Some(run) = loaded.config.runs.get(name) {
                settings.update(run.settings.key_bytes());
            }
        }
        Self {
            path: share.join(format!("{key}.{OWN_SLOTS}")),
            settings: settings.finalize().into(),
        }
    }

    /// The start and end of the restriction, in Unix milliseconds. Each save starts it anew.
    pub fn active(&self, now: u64) -> Option<(u64, u64)> {
        let bytes = fastgate_base::fs::regular::read(&self.path, 40).ok()??;
        let from = u64::from_le_bytes(bytes.strip_prefix(&self.settings)?.try_into().ok()?);
        let until = from.checked_add(7 * DAY_MS)?;
        (from <= now && now < until).then_some((from, until))
    }

    /// Whether the restriction stands and began at least a day ago, so that a run which still needs
    /// it saves it again. Once a day is enough to keep it from ending.
    pub fn renewable(&self, now: u64) -> bool {
        self.active(now)
            .is_some_and(|(from, _)| now - from >= DAY_MS)
    }

    pub fn save(&self, now: u64) -> Result<(), String> {
        let bytes = [&self.settings[..], &now.to_le_bytes()].concat();
        fastgate_base::fs::atomic::write_unflushed(&self.path, &bytes).map_err(|why| why.cause)
    }
}

/// The notes of the build folders one run builds in, each token read once.
#[derive(Default)]
pub struct Builds<'a> {
    share: Option<Folder<'a>>,
    pub(crate) slots: Option<Slots<'a>>,
    pub(crate) extra: Option<&'a (dyn Fn(&str) + Sync)>,
    /// The notes of each build folder asked about, `None` for one with no token.
    known: Mutex<BTreeMap<PathBuf, Option<Arc<Notes>>>>,
}

impl<'a> Builds<'a> {
    /// No notes: every hint they hold is missing.
    pub const fn none() -> Self {
        Self {
            share: None,
            slots: None,
            extra: None,
            known: Mutex::new(BTreeMap::new()),
        }
    }

    /// The notes kept in the home folder that `share` gives.
    pub fn new(share: Folder<'a>) -> Self {
        Self {
            share: Some(share),
            ..Self::none()
        }
    }

    /// Whether these notes have a home folder to read from.
    pub(crate) fn has_home(&self) -> bool {
        self.share.is_some()
    }

    /// Drops cached build-folder tokens and notes so a confirmation look reads the disk anew.
    pub(crate) fn refresh(&self) {
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The notes of `build`, when it has a token: one that its last build made.
    pub(crate) fn found(&self, build: &Path) -> Option<Arc<Notes>> {
        self.of(build, false)
    }

    /// The notes of `build`, its token made when it has none, for a build that just finished.
    pub(crate) fn made(&self, build: &Path) -> Option<Arc<Notes>> {
        self.of(build, true)
    }

    /// Reads the token of `build` once in the run, and asks for the home's folder only when it
    /// has one, so a build folder with no notes adds nothing to the home.
    fn of(&self, build: &Path, make: bool) -> Option<Arc<Notes>> {
        let share = self.share?;
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        match known.get(build) {
            Some(Some(notes)) => return Some(Arc::clone(notes)),
            Some(None) if !make => return None,
            _ => {}
        }
        let notes = Notes::open(share, build, make).map(Arc::new);
        known.insert(build.to_owned(), notes.clone());
        notes
    }
}

type SeenNotes = BTreeMap<(String, String), Option<Vec<u8>>>;

/// The notes of one build folder under one token.
pub(crate) struct Notes {
    folder: PathBuf,
    build: PathBuf,
    token: String,
    /// Cached reads of notes in this run, updated on writes and deletes.
    seen: Mutex<SeenNotes>,
}

impl Notes {
    fn open(share: Folder<'_>, build: &Path, make: bool) -> Option<Self> {
        let build = fastgate_base::path::canonical(build).ok()?;
        let token = match token(&build) {
            Some(token) => token,
            None if make => made_token(&build)?,
            None => return None,
        };
        let hash = Sha256::digest(build.as_os_str().as_encoded_bytes());
        let folder = share().ok()?.join(fastgate_base::hex::encode(&hash[..8]));
        Some(Self {
            folder,
            build,
            token,
            seen: Mutex::default(),
        })
    }

    /// The note `name` of the kind `kind`, when it was written under the build folder's token.
    pub(crate) fn read(&self, kind: &str, name: &str) -> Option<Vec<u8>> {
        let key = (kind.to_owned(), name.to_owned());
        if let Some(cached) = self
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return cached.clone();
        }
        let path = self.folder.join(kind).join(name);
        let found = fastgate_base::fs::regular::read(&path, 1 << 20)
            .ok()
            .flatten()
            .and_then(|bytes| {
                let body = bytes.strip_prefix(self.token.as_bytes())?;
                body.strip_prefix(b"\n").map(<[u8]>::to_vec)
            });
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, found.clone());
        found
    }

    /// Writes the note `name` of the kind `kind` under the build folder's token. A note that
    /// cannot be written is only missing next time.
    pub(crate) fn keep(&self, kind: &str, name: &str, body: &[u8]) {
        let folder = self.folder.join(kind);
        let mut private = fastgate_base::fs::atomic::private_dir_builder();
        if private.recursive(true).create(&folder).is_err() {
            return;
        }
        let of = self.folder.join(OF);
        let says = format!("{}\n{}", self.token, self.build.display());
        if std::fs::read_to_string(&of).ok().as_deref() != Some(says.as_str()) {
            let _ = fastgate_base::fs::atomic::write_unflushed(&of, says.as_bytes());
        }
        if fastgate_base::fs::atomic::write_unflushed(&folder.join(name), &self.text(body)).is_ok()
        {
            self.seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert((kind.to_owned(), name.to_owned()), Some(body.to_vec()));
        }
    }

    fn text(&self, body: &[u8]) -> Vec<u8> {
        [self.token.as_bytes(), b"\n", body].concat()
    }

    /// The files that say together that the note `name` of the kind `kind` stands with `body`, each
    /// with the digest of what it then holds: the build folder's token and the note.
    pub(crate) fn signs(&self, kind: &str, name: &str, body: &[u8]) -> Vec<(PathBuf, [u8; 32])> {
        let token = crate::stale_guard::store_dir(&self.build).join(TOKEN);
        let note = self.folder.join(kind).join(name);
        vec![
            (token, Sha256::digest(&self.token).into()),
            (note, Sha256::digest(self.text(body)).into()),
        ]
    }

    /// Removes the note `name` of the kind `kind`.
    pub(crate) fn forget(&self, kind: &str, name: &str) {
        let _ = std::fs::remove_file(self.folder.join(kind).join(name));
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((kind.to_owned(), name.to_owned()), None);
    }
}

/// The token of the build folder `build`, when one is there.
fn token(build: &Path) -> Option<String> {
    let path = crate::stale_guard::store_dir(build).join(TOKEN);
    let text = fastgate_base::fs::regular::read(&path, 128).ok()??;
    let token = String::from_utf8(text).ok()?;
    (!token.is_empty()).then_some(token)
}

/// A new token for `build`, or the one another worker made first.
fn made_token(build: &Path) -> Option<String> {
    let store = crate::stale_guard::store_dir(build);
    let mut private = fastgate_base::fs::atomic::private_dir_builder();
    private.recursive(true).create(&store).ok()?;
    let fresh = fastgate_base::random::uuid().ok()?;
    // A token lost to a power cut only voids the notes made under it.
    let (_made, _flushed) =
        fastgate_base::fs::atomic::create_new(&store.join(TOKEN), fresh.as_bytes()).ok()?;
    token(build)
}

/// The notes folders in `share` whose build folder is gone or holds another token: removed when
/// `apply`, else only named.
pub fn prune(share: &Path, apply: bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(share) else {
        return Vec::new();
    };
    let mut stale = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.path();
        if folder.extension().is_some_and(|ext| ext == OWN_SLOTS) {
            continue;
        }
        let of = std::fs::read_to_string(folder.join(OF)).unwrap_or_default();
        let (kept, build) = of.split_once('\n').unwrap_or_default();
        if kept.is_empty() || token(Path::new(build)).as_deref() != Some(kept) {
            if apply {
                let _ = std::fs::remove_dir_all(&folder);
            }
            stale.push(folder);
        }
    }
    stale
}

#[cfg(test)]
mod tests;
