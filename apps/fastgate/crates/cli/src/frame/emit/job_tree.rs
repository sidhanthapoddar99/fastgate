//! Optional recorder evidence follows the bounded verdict on its anonymous worker descriptor.
//! It has an independent limit and never becomes part of public output or retained reports.

use super::Bounded;
use crate::frame::worker::{RustTreeEvidence, TreeEvidence};
use std::io::Read;

pub(super) const SEPARATOR: u8 = 0;
pub(crate) const MAX_TREE_BYTES: usize = 32 << 20;
const RUST_CASES: u8 = b'R';

pub(super) enum Sidecar {
    Tree(TreeEvidence),
    Rust(Box<RustTreeEvidence>),
}

pub(super) fn append_tree(stdout: &mut String, evidence: &TreeEvidence) {
    append(stdout, None, evidence);
}

pub(super) fn append_rust_cases(stdout: &mut String, evidence: &RustTreeEvidence) {
    if append(stdout, Some(RUST_CASES), evidence)
        && let Some(producer) = &evidence.retained_producer
    {
        producer.handoff();
    }
}

fn append(stdout: &mut String, kind: Option<u8>, evidence: &impl serde::Serialize) -> bool {
    let mut writer = Bounded::new(MAX_TREE_BYTES - usize::from(kind.is_some()));
    if serde_json::to_writer(&mut writer, evidence).is_ok()
        && let Ok(encoded) = writer.finish()
    {
        stdout.push(char::from(SEPARATOR));
        if let Some(kind) = kind {
            stdout.push(char::from(kind));
        }
        stdout.push_str(&encoded);
        return true;
    }
    false
}

pub(super) fn read(reader: impl Read) -> Option<Sidecar> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_TREE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_TREE_BYTES {
        return None;
    }
    if let Some(rust_cases) = bytes.strip_prefix(&[RUST_CASES]) {
        serde_json::from_slice(rust_cases).ok().map(Sidecar::Rust)
    } else {
        serde_json::from_slice(&bytes).ok().map(Sidecar::Tree)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_TREE_BYTES, SEPARATOR, append_rust_cases};
    use crate::frame::{emit::read_job_packet, worker::RustTreeEvidence};
    use fastgate_observe::{QuestionLog, RunIdentity};
    use fastgate_run::{
        CaseId,
        contract::{RustCaseEvidence, RustCaseMode},
    };
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::{fs::File, io::Write};

    #[test]
    fn raw_rust_evidence_stays_out_of_the_worker_report() {
        let root = std::path::PathBuf::from("/checkout");
        let evidence = RustTreeEvidence {
            identity: RunIdentity {
                run_id: "work".into(),
                target: "rust".into(),
                lane: RustTreeEvidence::LANE.into(),
            },
            inventory: vec![CaseId("bin runs".into())],
            scratch: serde_json::from_str("[1,2]").unwrap(),
            retained: None,
            retained_producer: None,
            evidence: Box::new(RustCaseEvidence {
                started_unix_ns: 1,
                mode: RustCaseMode::TracedProducer,
                runtime_discovery: Vec::new(),
                producer_workspace: root.clone(),
                discovery_execs: Vec::new(),
                producer_directory: None,
                producer: Some(QuestionLog::from_parts(
                    root.clone(),
                    root,
                    Vec::new(),
                    Vec::new(),
                    0,
                )),
                executables: Vec::new(),
                cohort_digests: [("bin".into(), [1; 32])].into(),
                cases: Vec::new(),
            }),
        };
        let mut verdict =
            r#"{"document":{"ok":true,"exit_code":0},"text":"passed","diagnostics":""}"#.to_owned();
        let report_bytes = verdict.len();
        append_rust_cases(&mut verdict, &evidence);
        let mut file =
            File::from(memfd_create(c"fastgate-test-report", MemfdFlags::CLOEXEC).unwrap());
        file.write_all(verdict.as_bytes()).unwrap();
        let (packet, bytes) = read_job_packet(file).unwrap();
        assert_eq!(bytes, report_bytes);
        assert!(packet.tree.is_none());
        assert_eq!(serde_json::to_string(&packet).unwrap().len(), report_bytes);
        let decoded = packet.rust_cases.unwrap();
        assert_eq!(decoded.identity, evidence.identity);
        assert_eq!(decoded.inventory, evidence.inventory);
        assert_eq!(decoded.evidence, evidence.evidence);
        assert_eq!(decoded.scratch, evidence.scratch);
        assert!(decoded.retained.is_none());
    }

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
