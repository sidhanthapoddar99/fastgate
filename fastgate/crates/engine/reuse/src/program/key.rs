//! A program's key: each fact in a fixed order, every word with its length, so no two sets of
//! facts write the same bytes.

use super::Hash;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What one program's pass rests on. Paths are relative to the build folder or the checkout, so
/// another checkout with the same bytes gets the same key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// The digest of the program's bytes.
    pub program: Hash,
    /// Each library it loads, by where the loader finds it, with the digest of its bytes.
    pub loads: Vec<(String, Hash)>,
    /// The digest of its working folder, from [`super::folder`].
    pub folder: Hash,
    /// Each path its command names, with the digest of the file there, `None` when there is none.
    pub named: Vec<(String, Option<Hash>)>,
    /// The digest of the non-built group files this test counts, from [`super::DataReads`].
    pub reads: Hash,
    /// The words that say how it runs: its command, its settings and its target's, in the order
    /// the language gives them.
    pub definition: Vec<String>,
}

/// The key a program's pass is stored under: both its 32-byte digest and hex form.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    digest: Hash,
    hex: String,
}

impl Key {
    pub fn as_str(&self) -> &str {
        &self.hex
    }

    pub fn digest(&self) -> &Hash {
        &self.digest
    }
}

impl Facts {
    /// The parts that differ from `before`, by name, in the order the key holds them.
    pub fn changed_from(&self, before: &Facts) -> Vec<&'static str> {
        let parts = [
            ("its program", self.program != before.program),
            ("the libraries it loads", self.loads != before.loads),
            ("its working folder", self.folder != before.folder),
            ("the paths it names", self.named != before.named),
            ("the data files it counts", self.reads != before.reads),
            ("its definition", self.definition != before.definition),
        ];
        parts
            .iter()
            .filter(|(_, differs)| *differs)
            .map(|(name, _)| *name)
            .collect()
    }

    pub fn key(&self) -> Key {
        let mut hash = Sha256::new();
        let mut word = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        word(b"program");
        word(&self.program);
        let mut loads: Vec<_> = self.loads.iter().collect();
        loads.sort_unstable();
        word(b"loads");
        word(&(loads.len() as u64).to_le_bytes());
        for (path, digest) in loads {
            word(path.as_bytes());
            word(digest);
        }
        word(b"folder");
        word(&self.folder);
        let mut named: Vec<_> = self.named.iter().collect();
        named.sort_unstable();
        word(b"named");
        word(&(named.len() as u64).to_le_bytes());
        for (path, digest) in named {
            word(path.as_bytes());
            word(digest.as_ref().map_or(&b"absent"[..], |digest| &digest[..]));
        }
        word(b"reads");
        word(&self.reads);
        word(b"definition");
        word(&(self.definition.len() as u64).to_le_bytes());
        for part in &self.definition {
            word(part.as_bytes());
        }
        let digest: Hash = hash.finalize().into();
        Key {
            hex: fastgate_base::hex::encode(digest),
            digest,
        }
    }
}
