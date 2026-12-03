//! Optional recorder evidence follows the bounded verdict on its anonymous worker descriptor.
//! It has an independent limit and never becomes part of public output or retained reports.

use super::Bounded;
use crate::frame::worker::TreeEvidence;
use std::io::Read;

pub(super) const SEPARATOR: u8 = 0;
const MAX_TREE_BYTES: usize = 32 << 20;

pub(super) fn append(stdout: &mut String, tree: &TreeEvidence) {
    let mut writer = Bounded::new(MAX_TREE_BYTES);
    if serde_json::to_writer(&mut writer, tree).is_ok()
        && let Ok(encoded) = writer.finish()
    {
        stdout.push(char::from(SEPARATOR));
        stdout.push_str(&encoded);
    }
}

pub(super) fn read(reader: impl Read) -> Option<TreeEvidence> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_TREE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() <= MAX_TREE_BYTES {
        serde_json::from_slice(&bytes).ok()
    } else {
        None
    }
}
