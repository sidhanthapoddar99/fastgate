//! The records a segment holds, and their bytes.
//!
//! Each record carries the home key's code of its kind, key and bytes. Question-tree nodes and
//! coverage relations also hash to their keys. A pass names the key it is stored under, and that
//! key must be the home key's code of its recipe and answers.

use crate::disk::layout::{SEGMENT_NAME_BYTES, is_segment_name};
use crate::key::{Domain, Signer, same, strong_key};
use fastgate_segment::Record;
use fastgate_tree::{Coverage, Digest, PassRecord};
use sha2::{Digest as _, Sha256};

/// A question tree's root record or one of its nodes, under its digest.
pub(crate) const NODE: u32 = 1;
/// A coverage relation, under its digest.
pub(crate) const COVERAGE: u32 = 2;
/// A recipe's question tree: under W, the root digest of a shape a run of W asked.
pub(crate) const CANDIDATE: u32 = 3;
/// A pass record, under its strong key K.
pub(crate) const PASS: u32 = 4;

const CODE: usize = 32;

/// `payload` followed by the home key's code of it, stored as `kind` under `key`.
pub(crate) fn signed(signer: &dyn Signer, kind: u32, key: &Digest, payload: &[u8]) -> Vec<u8> {
    let code = signer.sign(Domain::Record, &digest(kind, key, payload));
    let mut bytes = Vec::with_capacity(payload.len() + CODE);
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&code);
    bytes
}

/// The payload of a signed record, when its code is this home's.
pub(crate) fn verified<'a>(
    signer: &dyn Signer,
    kind: u32,
    key: &Digest,
    bytes: &'a [u8],
) -> Option<&'a [u8]> {
    let split = bytes.len().checked_sub(CODE)?;
    let (payload, code) = bytes.split_at(split);
    let code: &[u8; CODE] = code.try_into().ok()?;
    same(
        &signer.sign(Domain::Record, &digest(kind, key, payload)),
        code,
    )
    .then_some(payload)
}

/// The pass a stored record holds, when it is this home's, names `key`, and `key` is the home key's
/// code of its recipe and answers.
pub(crate) fn read_pass(
    signer: &dyn Signer,
    key: &Digest,
    bytes: &[u8],
) -> Result<PassRecord, &'static str> {
    let payload = verified(signer, PASS, key, bytes).ok_or("a pass record fails its code")?;
    let record = PassRecord::decode(payload).map_err(|_| "a pass record breaks its format")?;
    if record.key != *key {
        return Err("a pass record names another key");
    }
    if strong_key(signer, &record.pass_digest()) != *key {
        return Err("a pass record's key is not its recipe's and answers'");
    }
    Ok(record)
}

/// A candidate's first published position, independent of where a merge later keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Rank {
    file: [u8; SEGMENT_NAME_BYTES],
    place: u64,
}

const RANKED_PAYLOAD: usize = 32 + SEGMENT_NAME_BYTES + 8;

impl Rank {
    /// A segment cannot contain any original rank newer than its own file name.
    pub(crate) fn newer_than_file(self, name: &str) -> bool {
        self.file.as_slice() > name.as_bytes()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    pub(crate) shape: Digest,
    pub(crate) rank: Rank,
}

impl Candidate {
    /// Records from ordinary publication have only the root. Merged records also carry the
    /// original file name and position, authenticated together with the root.
    pub(crate) fn read(
        signer: &dyn Signer,
        file: &str,
        record: &Record,
    ) -> Result<Option<Self>, &'static str> {
        let legacy = record.bytes.len() == 32 + CODE;
        let payload = verified(signer, CANDIDATE, &Digest(record.key), &record.bytes);
        if legacy {
            return Ok(payload.and_then(|payload| Self::original(file, record, payload)));
        }
        let candidate = payload
            .and_then(Self::moved)
            .ok_or("a ranked candidate fails authentication or format")?;
        if candidate.rank.newer_than_file(file) {
            return Err("a candidate's rank is newer than its containing segment");
        }
        Ok(Some(candidate))
    }

    fn original(file: &str, record: &Record, payload: &[u8]) -> Option<Self> {
        Some(Self {
            shape: Digest(payload.try_into().ok()?),
            rank: Rank {
                file: file.as_bytes().try_into().ok()?,
                place: record.place.to_bits(),
            },
        })
    }

    fn moved(payload: &[u8]) -> Option<Self> {
        let bytes: &[u8; RANKED_PAYLOAD] = payload.try_into().ok()?;
        let (shape, rest) = bytes.split_at(32);
        let (file, place) = rest.split_at(SEGMENT_NAME_BYTES);
        if !is_segment_name(std::str::from_utf8(file).ok()?) {
            return None;
        }
        Some(Self {
            shape: Digest(shape.try_into().ok()?),
            rank: Rank {
                file: file.try_into().ok()?,
                place: u64::from_le_bytes(place.try_into().ok()?),
            },
        })
    }

    pub(crate) fn encode(self, signer: &dyn Signer, weak: &Digest) -> Vec<u8> {
        let mut payload = Vec::with_capacity(RANKED_PAYLOAD);
        payload.extend_from_slice(self.shape.as_bytes());
        payload.extend_from_slice(&self.rank.file);
        payload.extend_from_slice(&self.rank.place.to_le_bytes());
        signed(signer, CANDIDATE, weak, &payload)
    }
}

/// The coverage relation named `name`, when its bytes hash to the name and are its one encoding.
pub(crate) fn read_coverage(signer: &dyn Signer, name: &Digest, record: &[u8]) -> Option<Coverage> {
    let bytes = verified(signer, COVERAGE, name, record)?;
    if Digest::of(bytes) != *name {
        return None;
    }
    let coverage = Coverage::decode(bytes).ok()?;
    (coverage.digest() == *name).then_some(coverage)
}

/// What a record's code signs: its kind, its key and its bytes, each framed with its length.
fn digest(kind: u32, key: &Digest, payload: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in [
        &b"fastgate-passes record"[..],
        &kind.to_le_bytes(),
        key.as_bytes(),
        payload,
    ] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}
