//! A bounded, optional worker input kept outside the command line.
use fastgate_base::fs::{atomic, regular};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::{NamedTempFile, TempPath};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedFile {
    path: PathBuf,
    sha256: String,
}

impl SealedFile {
    /// The written file, or why it could not be written.
    pub fn write(path: &Path, bytes: &[u8]) -> Result<Self, String> {
        atomic::write_unflushed(path, bytes).map_err(|why| why.cause)?;
        Ok(Self::of(path, bytes))
    }

    fn of(path: &Path, bytes: &[u8]) -> Self {
        Self {
            path: path.to_owned(),
            sha256: fastgate_base::hex::encode(Sha256::digest(bytes)),
        }
    }

    pub fn read(&self, max_bytes: usize) -> Option<Vec<u8>> {
        self.read_checked(max_bytes).ok()
    }

    /// The file's bytes, or why they cannot be used.
    pub fn read_checked(&self, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
        let missing = "it could not be opened";
        let file = regular::open(&self.path)
            .map_err(|_| missing)?
            .ok_or(missing)?;
        let len = file.metadata().map_err(|_| missing)?.len();
        if len > max_bytes as u64 {
            return Err("it is larger than a worker reads");
        }
        let bytes = regular::read_from(file, max_bytes).map_err(|_| "it could not be read")?;
        let actual = fastgate_base::hex::encode(Sha256::digest(&bytes));
        if actual != self.sha256 {
            return Err("its bytes differ from the ones written");
        }
        Ok(bytes)
    }
}

/// A sealed file that this process hands its workers. It goes when this drops, whatever ends the
/// run, because no person reads it.
#[derive(Debug)]
pub struct Handed {
    pub seal: SealedFile,
    _file: TempPath,
}

impl Handed {
    pub fn write(mut file: NamedTempFile, bytes: &[u8]) -> std::io::Result<Self> {
        file.write_all(bytes)?;
        let file = file.into_temp_path();
        Ok(Self {
            seal: SealedFile::of(&file, bytes),
            _file: file,
        })
    }
}
