//! Optional recorder evidence follows the bounded verdict on its anonymous worker descriptor.
//! It has an independent limit and never becomes part of public output or retained reports.

use super::Bounded;
use crate::frame::worker::TreeEvidence;
use std::io::Read;

pub(super) const SEPARATOR: u8 = 0;
pub(crate) const MAX_TREE_BYTES: usize = 32 << 20;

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

#[cfg(test)]
mod tests {
    use super::{MAX_TREE_BYTES, SEPARATOR};
    use crate::frame::emit::read_job_packet;
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::{fs::File, io::Write};

    #[test]
    fn an_invalid_or_oversized_trace_does_not_replace_the_worker_verdict() {
        let verdict = br#"{"document":{"ok":true,"exit_code":0},"text":"passed","diagnostics":""}"#;
        for oversized in [false, true] {
            let mut file =
                File::from(memfd_create(c"fastgate-test-report", MemfdFlags::CLOEXEC).unwrap());
            file.write_all(verdict).unwrap();
            file.write_all(&[SEPARATOR]).unwrap();
            if oversized {
                file.set_len((verdict.len() + 1 + MAX_TREE_BYTES + 1) as u64)
                    .unwrap();
            } else {
                file.write_all(b"malformed evidence").unwrap();
            }

            let (packet, bytes) = read_job_packet(file).unwrap();
            assert_eq!(packet.document["exit_code"], 0);
            assert_eq!(packet.text, "passed");
            assert_eq!(bytes, verdict.len());
            assert!(packet.tree.is_none());
        }
    }
}
