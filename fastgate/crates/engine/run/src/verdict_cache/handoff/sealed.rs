//! A bounded, optional worker input kept outside the command line.
use fastgate_base::fs::{atomic, claimed::Claimed, regular};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedFile {
    pub file: String,
    pub sha256: String,
}

impl SealedFile {
    /// The written file, or why it could not be written.
    pub fn write(dir: &Claimed, file: &str, bytes: &[u8]) -> Result<Self, String> {
        atomic::write_unflushed(&dir.path().join(file), bytes).map_err(|why| why.cause)?;
        Ok(Self {
            file: file.to_owned(),
            sha256: fastgate_base::hex::encode(Sha256::digest(bytes)),
        })
    }

    pub fn read(&self, dir: &Claimed, max_bytes: usize) -> Option<Vec<u8>> {
        self.read_checked(dir, max_bytes).ok()
    }

    /// The file's bytes, or why they cannot be used.
    pub fn read_checked(&self, dir: &Claimed, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
        let valid = !self.file.is_empty()
            && !self.file.contains(['/', '\\'])
            && self.file != "."
            && self.file != "..";
        if !valid {
            return Err("its name is not a plain file name");
        }
        let missing = "it could not be opened";
        let file = regular::open(&dir.path().join(&self.file))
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
