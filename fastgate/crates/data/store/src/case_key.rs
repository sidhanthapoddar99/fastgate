//! Opaque case identity. Only the home keeps the random key; history keeps the digest.

use crate::Home;
use fastgate_base::fs::{atomic, io_fault, regular};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

const CASE_KEY_FILE: &str = "case-key";
const KEY_LEN: usize = 32;

#[derive(Clone, Copy)]
pub struct CaseKeys([u8; KEY_LEN]);

impl Home {
    /// Reads a key already installed in the home without initializing one.
    pub fn existing_case_keys(&self) -> fastgate_diag::Result<Option<CaseKeys>> {
        read_key(&self.root().join(CASE_KEY_FILE))
    }

    pub fn case_keys(&self) -> fastgate_diag::Result<CaseKeys> {
        let path = self.root().join(CASE_KEY_FILE);
        if let Some(key) = read_key(&path)? {
            return Ok(key);
        }
        let mut bytes = [0; KEY_LEN];
        getrandom::fill(&mut bytes)
            .map_err(io::Error::from)
            .map_err(|e| io_fault(&path, "seeded from the system random source", &e))?;
        let _ = atomic::create_new(&path, &bytes)?;
        read_key(&path)?.ok_or_else(|| {
            io_fault(
                &path,
                "read",
                &io::Error::other("the case key disappeared during setup"),
            )
        })
    }
}

impl CaseKeys {
    /// HMAC-SHA256, with the private full ID as the message.
    pub fn for_case(&self, id: &str) -> String {
        fastgate_base::hex::encode(self.case_digest(id))
    }

    /// The same opaque case identity in its fixed-width storage form.
    pub fn case_digest(&self, id: &str) -> [u8; 32] {
        self.digest(&[], id.as_bytes())
    }

    /// An opaque results key. The cache digest can contain contributions from secrets.
    pub fn for_result(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fast-gate result key\0", digest)
    }

    /// An opaque key of a work in a run graph, for the same reason.
    pub fn for_graph(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fast-gate graph key\0", digest)
    }

    fn digest(&self, domain: &[u8], message: &[u8]) -> [u8; 32] {
        let mut inner_pad = [0x36; 64];
        let mut outer_pad = [0x5c; 64];
        for (i, byte) in self.0.iter().enumerate() {
            inner_pad[i] ^= byte;
            outer_pad[i] ^= byte;
        }
        let inner = Sha256::new()
            .chain_update(inner_pad)
            .chain_update(domain)
            .chain_update(message)
            .finalize();
        Sha256::new()
            .chain_update(outer_pad)
            .chain_update(inner)
            .finalize()
            .into()
    }
}

fn read_key(path: &Path) -> fastgate_diag::Result<Option<CaseKeys>> {
    let refuse = |why: String| io_fault(path, "read", &io::Error::other(why));
    let file = regular::open(path).map_err(|why| refuse(format!("{why:?}")))?;
    let Some(file) = file else { return Ok(None) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(|e| io_fault(path, "checked", &e))?
            .permissions()
            .mode();
        if mode & 0o777 != 0o600 {
            return Err(refuse("the case key must have mode 0600".into()));
        }
    }
    let bytes = regular::read_from(file, KEY_LEN).map_err(|why| refuse(format!("{why:?}")))?;
    let bytes = bytes
        .try_into()
        .map_err(|_| refuse("the case key has the wrong length".into()))?;
    Ok(Some(CaseKeys(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_case_hash_matches_the_hmac_sha256_reference_vector() {
        let mut key = [0; KEY_LEN];
        key[..20].fill(0x0b);
        assert_eq!(
            CaseKeys(key).for_case("Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
        );
    }
}
