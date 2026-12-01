use super::*;
use sha1::Sha1;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub(super) presence: Presence,
    pub(super) digest: [u8; 32],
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
struct Revision {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Revision {
    fn from(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mode: meta.mode(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }
    }

    fn modified_after(&self, boundary: (i64, i64)) -> bool {
        self.ctime >= boundary || self.mtime >= boundary
    }

    fn add_identity(&self, hash: &mut Sha256) {
        hash.update(self.dev.to_le_bytes());
        hash.update(self.ino.to_le_bytes());
        hash.update(self.size.to_le_bytes());
        hash.update(self.mtime.0.to_le_bytes());
        hash.update(self.mtime.1.to_le_bytes());
    }
}

impl Snapshot {
    pub(super) fn hint(&self) -> Option<(&Memo, [u8; 32])> {
        self.memo.as_ref().map(|memo| (memo, self.digest))
    }

    pub(super) fn stamp(self, path: PathBuf, kind: InputKind) -> InputStamp {
        InputStamp {
            path,
            kind,
            digest: self.digest,
            memo: self.memo,
        }
    }

    pub(super) fn changed_since(&self, start: SystemTime) -> bool {
        let Ok(time) = start.duration_since(UNIX_EPOCH) else {
            return true;
        };
        let Ok(seconds) = i64::try_from(time.as_secs()) else {
            return true;
        };
        self.revision
            .as_ref()
            .is_some_and(|item| item.modified_after((seconds, time.subsec_nanos().into())))
    }
}

pub(super) fn capture(root: &Path, path: &Path, kind: InputKind) -> io::Result<Snapshot> {
    capture_with_memo(root, path, kind, None)
}

pub(super) fn capture_with_memo(
    root: &Path,
    path: &Path,
    kind: InputKind,
    hint: Option<(&Memo, [u8; 32])>,
) -> io::Result<Snapshot> {
    if !path.is_absolute() || forbidden(path) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let real = match fs::canonicalize(path) {
        Ok(real) if !forbidden(&real) => real,
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => {
            return Ok(Snapshot {
                presence: Presence::Missing,
                digest: Sha256::digest(b"missing").into(),
                revision: None,
                memo: None,
            });
        }
        Err(why) => return Err(why),
    };
    let meta = fs::metadata(&real)?;
    let revision = Revision::from(&meta);
    let relative = real.strip_prefix(root).ok();
    let memo = if meta.is_file() && matches!(kind, InputKind::Content | InputKind::Executable) {
        relative.map(|relative| Memo {
            revision: revision.clone(),
            owner: (meta.uid(), meta.gid()),
            alias: (real != path)
                .then(|| Sha256::digest(relative.as_os_str().as_encoded_bytes()).into()),
        })
    } else {
        None
    };
    let digest = match hint {
        Some((hint, digest)) if memo.as_ref() == Some(hint) => digest,
        _ => hash_present(path, &real, relative, &meta, &revision, kind)?,
    };
    let tracks_directory = kind == InputKind::DirectoryListing;
    Ok(Snapshot {
        presence: Presence::Present,
        digest,
        revision: (!meta.is_dir() || tracks_directory).then_some(revision),
        memo,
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
    let mut hash = Sha256::new();
    hash.update(meta.mode().to_le_bytes());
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
    hash.update(meta.uid().to_le_bytes());
    hash.update(meta.gid().to_le_bytes());
    let project = relative.is_some();
    match (kind, meta.is_file(), meta.is_dir()) {
        (InputKind::DirectoryListing, _, true) => listing(&mut hash, real)?,
        (InputKind::Executable | InputKind::Content, true, _) if project => {
            content(&mut hash, real, revision)?;
        }
        (InputKind::Metadata, true, _) if project => hash.update(revision.size.to_le_bytes()),
        (InputKind::WorkingDirectory, _, true) | (InputKind::Content, _, true) => {}
        (InputKind::Metadata, _, true) => {}
        (_, true, _) => revision.add_identity(&mut hash),
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    if fs::canonicalize(path)? != real || Revision::from(&fs::metadata(real)?) != *revision {
        return Err(io::Error::other("input changed"));
    }
    Ok(hash.finalize().into())
}

fn content(hash: &mut Sha256, path: &Path, before: &Revision) -> io::Result<()> {
    let fd = openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let mut file = File::from(fd);
    if Revision::from(&file.metadata()?) != *before {
        return Err(io::Error::other("input changed before reading"));
    }
    let mut blob = Blob::new(before.size);
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        blob.update(&buffer[..count]);
    }
    if Revision::from(&file.metadata()?) != *before {
        return Err(io::Error::other("input changed while reading"));
    }
    blob.feed(hash);
    Ok(())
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
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_stat_uses_the_memo_but_same_size_replacements_are_rehashed() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("input");
        fs::write(&path, "before").unwrap();
        let stamp = capture(&root, &path, InputKind::Content).unwrap();
        let memo = stamp.memo.as_ref().unwrap();
        let hint = Some((memo, [42; 32]));
        let check = || capture_with_memo(&root, &path, InputKind::Content, hint).unwrap();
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

    #[test]
    fn redirecting_an_alias_to_a_new_name_for_the_same_inode_rechecks_the_digest() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let link = root.join("link");
        fs::write(root.join("first"), "same bytes").unwrap();
        fs::hard_link(root.join("first"), root.join("second")).unwrap();
        symlink("first", &link).unwrap();
        let stamp = capture(&root, &link, InputKind::Content).unwrap();
        fs::remove_file(&link).unwrap();
        symlink("second", &link).unwrap();
        let current = capture_with_memo(&root, &link, InputKind::Content, stamp.hint()).unwrap();
        assert_ne!(current.digest, stamp.digest);
    }

    #[test]
    fn the_working_bytes_use_gits_blob_framing() {
        let mut blob = Blob::new(3);
        blob.update(b"abc");
        assert_eq!(
            blob.0
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f"
        );
    }
}
