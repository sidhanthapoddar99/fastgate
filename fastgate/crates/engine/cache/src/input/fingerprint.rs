use super::*;
use fastgate_base::fs::{file, file::FileId};
use sha1::Sha1;
use std::time::Duration;

mod absent;
pub(in crate::input) mod compiled;

/// A file's stat vouches for its bytes only once its change and modification times are older
/// than this window and not in the future. A same-size rewrite in place within one filesystem
/// timestamp tick keeps the inode, size and times, so a file touched more recently, or dated
/// ahead of the clock, is hashed on every check, as Git does for racily clean entries.
const QUIET_WINDOW: Duration = Duration::from_secs(2);

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub(super) digest: [u8; 32],
    /// The kernel revision of the entry at the input's own path, which a command's look after it
    /// ran must find unchanged. `None` for an absent path and for a folder read only for its
    /// metadata.
    revision: Option<Revision>,
    memo: Option<Memo>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Memo {
    revision: Revision,
    owner: (u32, u32),
    alias: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Revision {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Revision {
    fn from_path(path: &Path, meta: &Metadata) -> io::Result<Self> {
        Ok(Self::observed(meta, file::id_with_metadata(path, meta)?))
    }

    fn from_file(file: &File) -> io::Result<Self> {
        Ok(Self::observed(&file.metadata()?, file::id_from_file(file)?))
    }

    fn observed(meta: &Metadata, id: FileId) -> Self {
        Self {
            dev: id.device,
            ino: id.inode,
            size: meta.len(),
            mode: file::attributes(meta),
            mtime: file::modified(meta),
            ctime: file::changed(meta).unwrap_or_default(),
        }
    }

    fn modified_after(&self, boundary: (i64, i64)) -> bool {
        self.ctime >= boundary || self.mtime >= boundary
    }

    fn quiet_at(&self, now: SystemTime) -> bool {
        // Last-write time alone does not vouch for bytes on Windows.
        if cfg!(windows) {
            return false;
        }
        now.checked_sub(QUIET_WINDOW)
            .and_then(stamp_of)
            .is_some_and(|boundary| !self.modified_after(boundary))
    }

    fn add_identity(&self, hash: &mut Sha256) {
        hash.update(self.dev.to_le_bytes());
        hash.update(self.ino.to_le_bytes());
        hash.update(self.size.to_le_bytes());
        hash.update(self.mtime.0.to_le_bytes());
        hash.update(self.mtime.1.to_le_bytes());
        hash.update(self.ctime.0.to_le_bytes());
        hash.update(self.ctime.1.to_le_bytes());
    }

    pub(super) fn feed_verdict_state(&self, hash: &mut Sha256) {
        self.add_identity(hash);
        hash.update(self.mode.to_le_bytes());
    }

    pub(super) fn changed_since(&self, boundary: (i64, i64)) -> bool {
        self.modified_after(boundary)
    }
}

impl Snapshot {
    #[cfg(test)]
    fn hint(&self) -> Option<(&Memo, [u8; 32])> {
        self.memo.as_ref().map(|memo| (memo, self.digest))
    }

    pub(super) fn stamp(self, path: PathBuf, kind: InputKind) -> InputStamp {
        InputStamp {
            path,
            kind,
            digest: self.digest,
            memo: self.memo,
            observation: self.revision,
        }
    }

    /// The same input as `other`: its presence, bytes and kernel revision. Whether either side
    /// could keep a memo depends on the clock, not the input, so it is left out.
    #[cfg(test)]
    fn same_input(&self, other: &Self) -> bool {
        (self.digest, &self.revision) == (other.digest, &other.revision)
    }
}

fn stamp_of(time: SystemTime) -> Option<(i64, i64)> {
    let time = time.duration_since(UNIX_EPOCH).ok()?;
    Some((
        i64::try_from(time.as_secs()).ok()?,
        time.subsec_nanos().into(),
    ))
}

#[cfg(test)]
fn capture(root: &Path, path: &Path, kind: InputKind) -> io::Result<Snapshot> {
    capture_with_memo(root, path, kind, None)
}

#[cfg(test)]
fn capture_with_memo(
    root: &Path,
    path: &Path,
    kind: InputKind,
    hint: Option<(&Memo, [u8; 32])>,
) -> io::Result<Snapshot> {
    capture_at(root, path, kind, hint, SystemTime::now())
}

pub(super) fn capture_at(
    root: &Path,
    path: &Path,
    kind: InputKind,
    hint: Option<(&Memo, [u8; 32])>,
    now: SystemTime,
) -> io::Result<Snapshot> {
    match kind {
        InputKind::CompiledBytes => return compiled::capture_compiled_bytes(path, hint, now),
        InputKind::CompiledDir => return compiled::capture_compiled_dir(root, path, hint, now),
        InputKind::CompiledLink => return compiled::capture_compiled_link(path),
        _ => {}
    }
    if !path.is_absolute() || forbidden(path) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let real = match fastgate_base::path::canonical(path) {
        Ok(real) if !forbidden(&real) => real,
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => return absent::snapshot(path),
        Err(why) => return Err(why),
    };
    let meta = fs::metadata(&real)?;
    let revision = Revision::from_path(&real, &meta)?;
    let relative = real.strip_prefix(root).ok();
    let memo = memo_for(path, &real, relative, &meta, &revision, kind, now);
    // A hint is used only when this check could keep a memo itself, so a racy file is hashed.
    let digest = match hint {
        Some((hint, digest)) if memo.as_ref() == Some(hint) => digest,
        _ => hash_present(path, &real, relative, &meta, &revision, kind)?,
    };
    Ok(Snapshot {
        digest,
        revision: (!meta.is_dir() || kind == InputKind::DirectoryListing).then_some(revision),
        memo,
    })
}

pub(super) fn missing_digest() -> [u8; 32] {
    Sha256::digest(b"missing").into()
}

pub(super) fn link_metadata(root: &Path, path: &Path, real: &Path) -> io::Result<[u8; 32]> {
    let meta = fs::metadata(real)?;
    hash_present(
        path,
        real,
        real.strip_prefix(root).ok(),
        &meta,
        &Revision::from_path(real, &meta)?,
        InputKind::Metadata,
    )
}

fn memo_for(
    path: &Path,
    real: &Path,
    relative: Option<&Path>,
    meta: &Metadata,
    revision: &Revision,
    kind: InputKind,
    now: SystemTime,
) -> Option<Memo> {
    let hashed = meta.is_file()
        && matches!(
            kind,
            InputKind::Content
                | InputKind::Executable
                | InputKind::NativeContent
                | InputKind::FileBytes
        );
    if !hashed || !revision.quiet_at(now) {
        return None;
    }
    let key = relative.or_else(|| (kind == InputKind::NativeContent).then_some(real));
    key.map(|relative| Memo {
        revision: revision.clone(),
        owner: owner(meta),
        alias: (real != path)
            .then(|| Sha256::digest(relative.as_os_str().as_encoded_bytes()).into()),
    })
}

fn hash_present(
    path: &Path,
    real: &Path,
    relative: Option<&Path>,
    meta: &Metadata,
    revision: &Revision,
    kind: InputKind,
) -> io::Result<[u8; 32]> {
    let mut hash = metadata_hash(path, real, relative, meta);
    let project = relative.is_some();
    match (kind, meta.is_file(), meta.is_dir()) {
        (InputKind::DirectoryListing, _, true) => listing(&mut hash, real)?,
        (InputKind::FileBytes, true, _) => content(&mut hash, real, revision)?,
        (InputKind::Executable | InputKind::Content, true, _) if project => {
            content(&mut hash, real, revision)?;
        }
        (InputKind::NativeContent, true, _) => {
            hash.update(b"native content\0");
            hash.update(revision.size.to_le_bytes());
            read_content(real, revision, |bytes| hash.update(bytes))?;
        }
        // A stat-only project file keys on its size, not its inode or times, so the same file in
        // another worktree matches; a test that branches on those without reading the file is
        // covered only by sampled reruns.
        (InputKind::Metadata, true, _) if project => hash.update(revision.size.to_le_bytes()),
        (InputKind::WorkingDirectory, _, true)
        | (InputKind::Content | InputKind::NativeContent, _, true) => {}
        (InputKind::Metadata, _, true) => {}
        (_, true, _) => revision.add_identity(&mut hash),
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    if fastgate_base::path::canonical(path)? != real
        || Revision::from_path(real, &fs::metadata(real)?)? != *revision
    {
        return Err(io::Error::other("input changed"));
    }
    Ok(hash.finalize().into())
}

pub(super) fn directory_digest(path: &Path, meta: &Metadata) -> [u8; 32] {
    metadata_hash(path, path, None, meta).finalize().into()
}

fn metadata_hash(path: &Path, real: &Path, relative: Option<&Path>, meta: &Metadata) -> Sha256 {
    let mut hash = Sha256::new();
    hash.update(file::attributes(meta).to_le_bytes());
    if real != path {
        match relative {
            Some(relative) => {
                hash.update(b"relative\0");
                hash.update(relative.as_os_str().as_encoded_bytes());
            }
            None => {
                hash.update(b"absolute\0");
                hash.update(real.as_os_str().as_encoded_bytes());
            }
        }
    }
    let (user, group) = owner(meta);
    hash.update(user.to_le_bytes());
    hash.update(group.to_le_bytes());
    hash
}

fn content(hash: &mut Sha256, path: &Path, before: &Revision) -> io::Result<()> {
    let mut blob = Blob::new(before.size);
    read_content(path, before, |bytes| blob.update(bytes))?;
    blob.feed(hash);
    Ok(())
}

fn read_content(path: &Path, before: &Revision, mut consume: impl FnMut(&[u8])) -> io::Result<()> {
    let mut file = open_content(path)?;
    if Revision::from_file(&file)? != *before {
        return Err(io::Error::other("input changed before reading"));
    }
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        consume(&buffer[..count]);
    }
    if Revision::from_file(&file)? != *before {
        return Err(io::Error::other("input changed while reading"));
    }
    Ok(())
}

#[cfg(unix)]
fn owner(meta: &Metadata) -> (u32, u32) {
    use std::os::unix::fs::MetadataExt;
    (meta.uid(), meta.gid())
}

#[cfg(windows)]
fn owner(_: &Metadata) -> (u32, u32) {
    (0, 0)
}

#[cfg(unix)]
fn open_content(path: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    Ok(File::from(openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?))
}

#[cfg(windows)]
fn open_content(path: &Path) -> io::Result<File> {
    fastgate_base::fs::regular::open(path)
        .map_err(|error| io::Error::other(format!("could not open cache input: {error:?}")))?
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

// Frame the actual working bytes as Git blobs. A clean tracked file has the
// same object ID in Git. The SHA-256 contribution also covers SHA-1 collisions.
struct Blob(Sha1, Sha256);

impl Blob {
    fn new(size: u64) -> Self {
        let mut blob = Self(Sha1::new(), Sha256::new());
        blob.update(format!("blob {size}\0").as_bytes());
        blob
    }

    fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
        self.1.update(bytes);
    }

    fn feed(self, digest: &mut Sha256) {
        digest.update(self.0.finalize());
        digest.update(self.1.finalize());
    }
}

fn listing(hash: &mut Sha256, path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        let kind = entry.file_type()?;
        hash.update(name.len().to_le_bytes());
        hash.update(name);
        hash.update([
            kind.is_file() as u8,
            kind.is_dir() as u8,
            kind.is_symlink() as u8,
        ]);
    }
    Ok(())
}

#[cfg(test)]
mod build_profile;

#[cfg(test)]
mod tests {
    use super::*;

    // A check made this long after the fixture's writes sees them as quiet.
    fn later() -> SystemTime {
        SystemTime::now() + QUIET_WINDOW * 5
    }

    // Windows keeps no stat memo, because a last-write time alone does not vouch for bytes
    // there, so this memo test has nothing to observe on Windows.
    #[cfg(unix)]
    #[test]
    fn an_unchanged_stat_uses_the_memo_but_same_size_replacements_are_rehashed() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "before").unwrap();
        let stamp = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        let memo = stamp.memo.as_ref().unwrap();
        let hint = Some((memo, [42; 32]));
        let check = || capture_at(&root, &path, InputKind::Content, hint, later()).unwrap();
        assert_eq!(check().digest, [42; 32]);

        let substitute = root.join("substitute");
        fs::write(&substitute, "change").unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        File::open(&substitute)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        fs::rename(substitute, &path).unwrap();
        let changed = check().digest;
        assert_ne!(changed, [42; 32]);
        assert_ne!(changed, stamp.digest);
    }

    // Windows keeps no stat memo, because a last-write time alone does not vouch for bytes
    // there, so this memo test has nothing to observe on Windows.
    #[cfg(unix)]
    #[test]
    fn a_freshly_written_file_keeps_no_memo_and_ignores_a_matching_hint() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "green\n").unwrap();
        let fresh = capture(&root, &path, InputKind::Content).unwrap();
        assert_eq!(fresh.memo, None);
        assert_eq!(fresh.hint(), None);

        // A memo of this exact revision, as an aged check would keep it, with a stale digest.
        let aged = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        let hint = Some((aged.memo.as_ref().unwrap(), [42; 32]));
        let now = capture_with_memo(&root, &path, InputKind::Content, hint).unwrap();
        assert_eq!(now.digest, fresh.digest);
        assert_eq!(now.memo, None);
    }

    // Windows keeps no stat memo, because a last-write time alone does not vouch for bytes
    // there, so this memo test has nothing to observe on Windows.
    #[cfg(unix)]
    #[test]
    fn a_same_size_rewrite_in_place_within_one_tick_is_seen_by_the_recheck() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "green\n").unwrap();
        let before = capture(&root, &path, InputKind::Content).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, b"red!!\n").unwrap();
        file.set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        drop(file);

        // Every stat field now matches a memo kept for the old bytes, as when the rewrite lands
        // in the same timestamp tick; only the quiet window stops the stale digest.
        let racy = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        let hint = Some((racy.memo.as_ref().unwrap(), before.digest));
        let after = capture_with_memo(&root, &path, InputKind::Content, hint).unwrap();
        assert_ne!(after.digest, before.digest);
        assert_eq!(after.digest, racy.digest);
        assert!(!before.same_input(&after));
    }

    #[test]
    fn a_file_dated_ahead_of_the_clock_keeps_no_memo() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "future").unwrap();
        let ahead = later() + QUIET_WINDOW * 100;
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(ahead))
            .unwrap();
        let stamp = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        assert_eq!(stamp.memo, None);
    }

    // Windows keeps no stat memo, because a last-write time alone does not vouch for bytes
    // there, so this memo test has nothing to observe on Windows.
    #[cfg(unix)]
    #[test]
    fn a_memo_appearing_as_a_file_ages_does_not_count_as_a_change() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "steady").unwrap();
        let fresh = capture(&root, &path, InputKind::Content).unwrap();
        let aged = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        assert_ne!(fresh.memo, aged.memo);
        assert!(fresh.same_input(&aged));
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_no_memo_even_for_a_quiet_file() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(fixture.path()).unwrap();
        let path = root.join("input");
        fs::write(&path, "steady").unwrap();
        let fresh = capture(&root, &path, InputKind::Content).unwrap();
        let aged = capture_at(&root, &path, InputKind::Content, None, later()).unwrap();
        assert_eq!((fresh.hint(), aged.hint()), (None, None));
        let again = capture_with_memo(&root, &path, InputKind::Content, None).unwrap();
        assert!(fresh.same_input(&aged) && aged.same_input(&again));
    }

    #[cfg(unix)]
    #[test]
    fn redirecting_an_alias_to_a_new_name_for_the_same_inode_rechecks_the_digest() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let link = root.join("link");
        fs::write(root.join("first"), "same bytes").unwrap();
        fs::hard_link(root.join("first"), root.join("second")).unwrap();
        symlink("first", &link).unwrap();
        let stamp = capture_at(&root, &link, InputKind::Content, None, later()).unwrap();
        assert!(stamp.memo.is_some());
        fs::remove_file(&link).unwrap();
        symlink("second", &link).unwrap();
        let current = capture_at(&root, &link, InputKind::Content, stamp.hint(), later()).unwrap();
        assert_ne!(current.digest, stamp.digest);
    }

    #[test]
    fn the_working_bytes_use_gits_blob_framing() {
        let mut blob = Blob::new(3);
        blob.update(b"abc");
        assert_eq!(
            fastgate_base::hex::encode(blob.0.finalize()),
            "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f"
        );
    }
}
