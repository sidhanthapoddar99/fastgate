//! Authenticated creation records kept outside the Cargo roots they name.

use crate::{
    Area, CacheShare, CaseKeys, Home, ProjectId, atomic, case_key, entry_dir, fault, regular,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

#[cfg(test)]
mod tests;

const DIRECTORY: &str = "cargo-roots";
const VERSION: &[u8; 8] = b"FGCARG01";
const TAG_LEN: usize = 32;
const MAX_RUN: usize = 256;
const RECORD_LIMIT: usize = VERSION.len() + 32 + 44 + MAX_RUN + TAG_LEN;

/// The identity of a pinned Cargo directory. Birth time is in nanoseconds since the epoch,
/// and mode contains the permission, set-ID and sticky bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CargoRootIdentity {
    pub mount: u64,
    pub device: (u32, u32),
    pub inode: u64,
    pub born: i64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

impl CargoRootIdentity {
    fn private(self) -> bool {
        self.mount != 0 && self.inode != 0 && self.born != 0 && self.mode == 0o700
    }

    fn encode(self, body: &mut Vec<u8>) {
        body.extend(self.mount.to_le_bytes());
        body.extend(self.device.0.to_le_bytes());
        body.extend(self.device.1.to_le_bytes());
        body.extend(self.inode.to_le_bytes());
        body.extend(self.born.to_le_bytes());
        body.extend(self.uid.to_le_bytes());
        body.extend(self.gid.to_le_bytes());
        body.extend(self.mode.to_le_bytes());
    }
}

impl Home {
    /// Publishes a record for a newly created and pinned private directory owned by the current
    /// account. The caller must prove creation and serialize it with other users of this target.
    pub fn record_cargo_root_creation(
        &self,
        project: &ProjectId,
        target: &Path,
        root: CargoRootIdentity,
        run: &str,
    ) -> fastgate_diag::Result<atomic::Written> {
        let record = Location::new(self, project, target)
            .filter(|_| root.private() && valid_run(run))
            .ok_or_else(|| invalid(target, "recorded with an invalid root, identity or run"))?;
        let storage = record.prepare_storage(self, project, root.uid)?;
        let path = record.file();
        match fs::symlink_metadata(&path) {
            Ok(meta) if private_file(&meta, root.uid) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err(invalid(&path, "replaced as a private Cargo record")),
            Err(error) => return Err(fault::io(&path, "checked", &error)),
        }
        let mut bytes = record.prefix(root);
        bytes.extend_from_slice(run.as_bytes());
        let tag = self.case_keys()?.for_cargo_root_record(&bytes);
        bytes.extend(tag);
        Ok(storage.and(atomic::write(&path, &bytes)?))
    }

    /// Returns the creating run only when the exact target and its live, owner-checked identity
    /// match an authenticated record. Missing or invalid records never qualify. This reads only.
    pub fn verified_cargo_root_creation(
        &self,
        project: &ProjectId,
        target: &Path,
        live: CargoRootIdentity,
    ) -> fastgate_diag::Result<Option<String>> {
        let Some(record) = Location::new(self, project, target).filter(|_| live.private()) else {
            return Ok(None);
        };
        if !matches!(
            directories(self.root(), &record.directory, live.uid, true)?,
            Directories::Owned
        ) {
            return Ok(None);
        }
        let Some(bytes) = read_record(&record.file(), live.uid)? else {
            return Ok(None);
        };
        let Some(keys) = self.existing_case_keys()? else {
            return Ok(None);
        };
        Ok(verified_run(&record.prefix(live), &bytes, &keys).map(str::to_owned))
    }
}

struct Location {
    directory: PathBuf,
    binding: [u8; 32],
}

impl Location {
    fn new(home: &Home, project: &ProjectId, target: &Path) -> Option<Self> {
        let directory = home
            .path(Area::Cache)
            .join(project.folder_name())
            .join(CacheShare::Lint.name())
            .join(DIRECTORY);
        if target.file_name().is_none()
            || !target.is_absolute()
            || directory.starts_with(target)
            || target.components().any(|part| part == Component::ParentDir)
            || target.components().collect::<PathBuf>().as_os_str() != target.as_os_str()
        {
            return None;
        }
        let binding = Sha256::new()
            .chain_update(project.as_str().as_bytes())
            .chain_update([0])
            .chain_update(target.as_os_str().as_encoded_bytes())
            .finalize()
            .into();
        Some(Self { directory, binding })
    }

    fn file(&self) -> PathBuf {
        self.directory.join(case_key::hex(self.binding))
    }

    fn prepare_storage(
        &self,
        home: &Home,
        project: &ProjectId,
        uid: u32,
    ) -> fastgate_diag::Result<atomic::Written> {
        let lint = self
            .directory
            .parent()
            .expect("the metadata directory is inside lint");
        let existing = match directories(home.root(), lint, uid, false)? {
            Directories::Owned => true,
            Directories::Absent => false,
            Directories::Untrusted => {
                return Err(invalid(lint, "used as owned Cargo record storage"));
            }
        };
        let (_, cached) = home.cache_dir(CacheShare::Lint, project)?;
        if !matches!(
            directories(home.root(), lint, uid, false)?,
            Directories::Owned
        ) {
            return Err(invalid(lint, "used as owned Cargo record storage"));
        }
        let directory = entry_dir(&self.directory)?;
        if !matches!(
            directories(home.root(), &self.directory, uid, true)?,
            Directories::Owned
        ) {
            return Err(invalid(
                &self.directory,
                "used as private Cargo record storage",
            ));
        }
        // The old project claim's durability cannot affect a write below an existing lint folder.
        Ok(if existing {
            directory
        } else {
            cached.and(directory)
        })
    }

    fn prefix(&self, identity: CargoRootIdentity) -> Vec<u8> {
        let mut bytes = VERSION.to_vec();
        bytes.extend(self.binding);
        identity.encode(&mut bytes);
        bytes
    }
}

fn valid_run(run: &str) -> bool {
    !run.is_empty() && run.len() <= MAX_RUN && !run.chars().any(char::is_control)
}

fn verified_run<'a>(prefix: &[u8], record: &'a [u8], keys: &CaseKeys) -> Option<&'a str> {
    let (body, tag) = record.split_at_checked(record.len().checked_sub(TAG_LEN)?)?;
    let run = std::str::from_utf8(body.strip_prefix(prefix)?).ok()?;
    let expected = keys.for_cargo_root_record(body);
    let difference = expected
        .iter()
        .zip(tag)
        .fold(0, |different, (a, b)| different | (a ^ b));
    (difference == 0 && valid_run(run)).then_some(run)
}

enum Directories {
    Owned,
    Absent,
    Untrusted,
}

fn directories(
    home: &Path,
    directory: &Path,
    uid: u32,
    private: bool,
) -> fastgate_diag::Result<Directories> {
    let parents: Vec<_> = directory
        .ancestors()
        .take_while(|path| path.starts_with(home))
        .collect();
    for path in parents.into_iter().rev() {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Directories::Absent),
            Err(why) => return Err(fault::io(path, "checked", &why)),
        };
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
            return Ok(Directories::Untrusted);
        }
        if private && path == directory && meta.mode() & 0o7777 != 0o700 {
            return Ok(Directories::Untrusted);
        }
    }
    Ok(Directories::Owned)
}

fn read_record(path: &Path, uid: u32) -> fastgate_diag::Result<Option<Vec<u8>>> {
    let Some(file) = regular_result(path, regular::open(path))?.flatten() else {
        return Ok(None);
    };
    let metadata = File::metadata(&file).map_err(|why| fault::io(path, "checked", &why))?;
    if !private_file(&metadata, uid) {
        return Ok(None);
    }
    regular_result(path, regular::read_from(file, RECORD_LIMIT))
}

fn regular_result<T>(
    path: &Path,
    result: Result<T, regular::Refused>,
) -> fastgate_diag::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(regular::Refused::Failed(why)) => Err(fault::io(path, "read", &why)),
        Err(regular::Refused::NotRegular(_) | regular::Refused::TooLong) => Ok(None),
    }
}

fn private_file(meta: &Metadata, uid: u32) -> bool {
    meta.is_file() && meta.uid() == uid && meta.mode() & 0o7777 == 0o600 && meta.nlink() == 1
}

fn invalid(path: &Path, reason: &str) -> Box<fastgate_diag::Diagnostic> {
    fault::io(path, reason, &io::Error::from(io::ErrorKind::InvalidData))
}
