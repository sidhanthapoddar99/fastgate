//! Opaque case identity. Only the home keeps the random key; history keeps the digest.

use crate::{Home, atomic, fault, regular};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const CASE_KEY_FILE: &str = "case-key";
const KEY_LEN: usize = 32;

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
        File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut bytes))
            .map_err(|e| fault::io(&path, "seeded from the system random source", &e))?;
        let _ = atomic::create_new(&path, &bytes)?;
        read_key(&path)?.ok_or_else(|| {
            fault::io(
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
        hex(self.case_digest(id))
    }

    /// The same opaque case identity in its fixed-width storage form.
    pub fn case_digest(&self, id: &str) -> [u8; 32] {
        self.digest(&[], id.as_bytes())
    }

    /// An opaque results key. The cache digest can contain contributions from secrets.
    pub fn for_result(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fast-gate result key\0", digest)
    }

    /// The opaque key for a reusable tree pass.
    pub fn for_tree_pass(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fastgate tree pass key\0", digest)
    }

    /// Authenticates one record in the shared tree store.
    pub fn for_tree_record(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fastgate tree record\0", digest)
    }

    /// Authenticates one checkout's tree seal.
    pub fn for_tree_seal(&self, digest: &[u8; 32]) -> [u8; 32] {
        self.digest(b"fastgate tree seal\0", digest)
    }

    #[cfg(any(unix, test))]
    pub(crate) fn for_cargo_root_record(&self, bytes: &[u8]) -> [u8; 32] {
        self.digest(b"fastgate cargo root creation\0", bytes)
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

pub(crate) fn hex(bytes: [u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a string");
    }
    hex
}

fn read_key(path: &Path) -> fastgate_diag::Result<Option<CaseKeys>> {
    let refuse = |why: String| fault::io(path, "read", &io::Error::other(why));
    let file = regular::open(path).map_err(|why| refuse(format!("{why:?}")))?;
    let Some(file) = file else { return Ok(None) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(|e| fault::io(path, "checked", &e))?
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

    #[test]
    fn tree_authentication_domains_are_distinct() {
        let keys = CaseKeys([0x0b; KEY_LEN]);
        let digest = [0x07; KEY_LEN];
        let values = [
            keys.for_result(&digest),
            keys.for_tree_pass(&digest),
            keys.for_tree_record(&digest),
            keys.for_tree_seal(&digest),
            keys.for_cargo_root_record(&digest),
        ];
        assert_eq!(
            hex(values[1]),
            "228848cf8919e41f056a87e8919a4149797e423a3977302ded6808bdc73cff79",
        );
        assert_eq!(
            values
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            values.len()
        );
    }
}
