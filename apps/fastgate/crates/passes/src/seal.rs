//! Seals: one per checkout in `seals/`, named by the digest of the checkout's physical path and the
//! device and inode of its root folder, and replaced whole by rename. The seal carries the
//! checkout's identity, so a sweep can tell whether its checkout still exists and is the same
//! folder, and a reader refuses a seal that names another checkout.

use crate::Store;
use crate::compact::try_lock;
use crate::disk::file;
use crate::disk::layout::seal_name;
use crate::error::At;
use crate::key::Domain;
use fastgate_segment::{Seal, Unsealed};
use rustix::fs::FlockOperation;
use sha2::{Digest as _, Sha256};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const IDENTITY_TAG: &[u8] = b"fastgate checkout\0";

/// A checkout: its root folder's physical path, device and inode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

/// What reading a checkout's seal found. A seal is a cache, so one that cannot be used only costs
/// a fresh look at the tree.
pub enum SealRead {
    Absent,
    Found(Box<Seal>),
    /// A file is there, but it is not a whole seal written by this home for this checkout.
    Unusable(String),
}

impl Checkout {
    /// The checkout whose root folder is `root`, with every link in its path resolved.
    pub fn of(root: &Path) -> io::Result<Checkout> {
        let path = root.canonicalize()?;
        let meta = std::fs::metadata(&path)?;
        if !meta.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a folder",
                path.display()
            )));
        }
        Ok(Checkout {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dev(&self) -> u64 {
        self.dev
    }

    pub fn ino(&self) -> u64 {
        self.ino
    }

    /// The bytes a seal's identity column holds.
    pub fn identity(&self) -> Vec<u8> {
        let path = self.path.as_os_str().as_bytes();
        let mut bytes = Vec::with_capacity(IDENTITY_TAG.len() + 24 + path.len());
        bytes.extend_from_slice(IDENTITY_TAG);
        bytes.extend_from_slice(&self.dev.to_le_bytes());
        bytes.extend_from_slice(&self.ino.to_le_bytes());
        bytes.extend_from_slice(&(path.len() as u64).to_le_bytes());
        bytes.extend_from_slice(path);
        bytes
    }

    /// The checkout a seal's identity column names, when it holds exactly one.
    pub fn from_identity(bytes: &[u8]) -> Option<Checkout> {
        let rest = bytes.strip_prefix(IDENTITY_TAG)?;
        let word = |at: usize| Some(u64::from_le_bytes(rest.get(at..at + 8)?.try_into().ok()?));
        let (dev, ino, len) = (word(0)?, word(8)?, word(16)?);
        let path = rest.get(24..)?;
        (path.len() as u64 == len && !path.is_empty()).then(|| Checkout {
            path: PathBuf::from(OsStr::from_bytes(path)),
            dev,
            ino,
        })
    }

    /// Whether the folder at the checkout's path is still the same folder.
    pub fn exists(&self) -> io::Result<bool> {
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) => Ok(meta.is_dir() && meta.dev() == self.dev && meta.ino() == self.ino),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// The seal's file name.
    pub(crate) fn file_name(&self) -> String {
        seal_name(&Sha256::digest(self.identity()).into())
    }
}

impl Store {
    /// Signs `seal` with the home's key and replaces the checkout's seal with it.
    pub fn write_seal(&self, checkout: &Checkout, seal: Unsealed) -> fastgate_diag::Result<()> {
        let code = self.signer().sign(Domain::Seal, seal.digest());
        let bytes = seal.seal(&code);
        let folder = &self.live.seals;
        let name = checkout.file_name();
        let path = folder.join(&name);
        let Some(_lock) = try_lock(folder, FlockOperation::NonBlockingLockShared)
            .at(&path, "locked for replacement")?
        else {
            return Ok(());
        };
        let previous = folder.file_size(&name).at(&path, "measured")?.unwrap_or(0);
        if self.seal_fits(previous, bytes.len() as u64)? {
            file::replace(folder, &name, &bytes).at(&path, "replaced")?;
        }
        Ok(())
    }

    /// Reads the checkout's seal whole, in one read, and checks its code and its identity.
    pub fn read_seal(&self, checkout: &Checkout) -> fastgate_diag::Result<SealRead> {
        let folder = &self.live.seals;
        let name = checkout.file_name();
        let path = folder.join(&name);
        let file = match folder.open_file(&name) {
            Ok(Some(file)) => file,
            Ok(None) => return Ok(SealRead::Absent),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return Ok(SealRead::Unusable(e.to_string()));
            }
            Err(e) => return Err(e).at(&path, "opened"),
        };
        let signer = self.signer();
        match Seal::read(&file, |digest| signer.sign(Domain::Seal, digest)) {
            Ok(seal) if seal.identity() == checkout.identity() => {
                Ok(SealRead::Found(Box::new(seal)))
            }
            Ok(_) => Ok(SealRead::Unusable("the seal names another checkout".into())),
            Err(fastgate_segment::Error::Io(e)) => Err(e).at(&path, "read"),
            Err(e) => Ok(SealRead::Unusable(e.to_string())),
        }
    }
}
