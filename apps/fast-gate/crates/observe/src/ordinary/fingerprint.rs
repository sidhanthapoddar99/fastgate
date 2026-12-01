use super::*;
use sha1::Sha1;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub(super) presence: Presence,
    pub(super) digest: [u8; 32],
    revision: Option<Revision>,
}

#[derive(Debug, Eq, PartialEq)]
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
            });
        }
        Err(why) => return Err(why),
    };
    let meta = fs::metadata(&real)?;
    let revision = Revision::from(&meta);
    let mut hash = Sha256::new();
    hash.update(meta.mode().to_le_bytes());
    if real != path {
        match real.strip_prefix(root) {
            Ok(relative) => {
                hash.update(b"relative\0");
                hash.update(relative.as_os_str().as_encoded_bytes());
            }
            Err(_) => {
                hash.update(b"absolute\0");
                hash.update(real.as_os_str().as_encoded_bytes());
            }
        }
    }
    hash.update(meta.uid().to_le_bytes());
    hash.update(meta.gid().to_le_bytes());
    let project = real.starts_with(root);
    match (kind, meta.is_file(), meta.is_dir()) {
        (InputKind::DirectoryListing, _, true) => listing(&mut hash, &real)?,
        (InputKind::Executable | InputKind::Content, true, _) if project => {
            content(&mut hash, &real, &revision)?;
        }
        (InputKind::Metadata, true, _) if project => hash.update(revision.size.to_le_bytes()),
        (InputKind::WorkingDirectory, _, true) | (InputKind::Content, _, true) => {}
        (InputKind::Metadata, _, true) => {}
        (_, true, _) => revision.add_identity(&mut hash),
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    if fs::canonicalize(path)? != real || Revision::from(&fs::metadata(&real)?) != revision {
        return Err(io::Error::other("input changed"));
    }
    let tracks_directory = kind == InputKind::DirectoryListing;
    Ok(Snapshot {
        presence: Presence::Present,
        digest: hash.finalize().into(),
        revision: (!meta.is_dir() || tracks_directory).then_some(revision),
    })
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
