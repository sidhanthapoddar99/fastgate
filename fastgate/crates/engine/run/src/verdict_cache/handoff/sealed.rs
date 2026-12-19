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
    pub fn write(dir: &Claimed, file: &str, bytes: &[u8]) -> Option<Self> {
        atomic::write_unflushed(&dir.path().join(file), bytes).ok()?;
        Some(Self {
            file: file.to_owned(),
            sha256: fastgate_base::hex::encode(Sha256::digest(bytes)),
        })
    }

    pub fn read(&self, dir: &Claimed, max_bytes: usize) -> Option<Vec<u8>> {
        let valid = !self.file.is_empty()
            && !self.file.contains(['/', '\\'])
            && self.file != "."
            && self.file != "..";
        if !valid {
            return None;
        }
        let file = regular::open(&dir.path().join(&self.file)).ok()??;
        if file.metadata().ok()?.len() > max_bytes as u64 {
            return None;
        }
        let bytes = regular::read_from(file, max_bytes).ok()?;
        let actual = fastgate_base::hex::encode(Sha256::digest(&bytes));
        (actual == self.sha256).then_some(bytes)
    }
}
