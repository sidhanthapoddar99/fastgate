use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Read, Write},
};

const MAX_BYTES: usize = 128 * 1024;
pub(super) type Variables = BTreeMap<OsString, OsString>;

pub(super) struct Environment(Vec<u8>);

impl Environment {
    pub(super) fn encode(values: &Variables) -> io::Result<Self> {
        if values.iter().any(|(name, value)| {
            let name = name.as_encoded_bytes();
            name.is_empty()
                || name.contains(&b'=')
                || name.contains(&0)
                || value.as_encoded_bytes().contains(&0)
        }) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // The same ordered pairs are sent to exec and fingerprinted for the cache.
        let pairs: Vec<_> = values.iter().collect();
        let bytes = serde_json::to_vec(&pairs).map_err(|_| io::ErrorKind::InvalidData)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(bytes))
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }

    pub(super) fn write(&self, mut socket: impl Write) -> io::Result<()> {
        socket.write_all(&(self.0.len() as u32).to_le_bytes())?;
        socket.write_all(&self.0)
    }
}

pub(super) fn read(mut socket: impl Read) -> io::Result<Variables> {
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    socket.read_exact(&mut bytes)?;
    let pairs: Vec<(OsString, OsString)> =
        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    let count = pairs.len();
    let values: Variables = pairs.into_iter().collect();
    if values.len() != count {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(values)
}
