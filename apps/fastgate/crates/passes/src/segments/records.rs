//! The records a segment holds, and their bytes.
//!
//! Each record carries the home key's code of its kind, key and bytes. Question-tree nodes and
//! coverage relations also hash to their keys. A pass names the key it is stored under, and that
//! key must be the home key's code of its recipe and answers.

use crate::key::{Domain, Signer, same, strong_key};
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

/// The question tree a candidate record of `weak` names, when the record is this home's.
pub(crate) fn read_candidate(signer: &dyn Signer, weak: &Digest, bytes: &[u8]) -> Option<Digest> {
    let payload = verified(signer, CANDIDATE, weak, bytes)?;
    Some(Digest(payload.try_into().ok()?))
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
