//! The v5 launch records and monitor sidecars, read and written back. Every fixture in
//! `tests/fixtures/launch-v5/` is a record shape some fastgate writes or must read. Each one is
//! read the way the store reads it and encoded the way the store writes it, and the bytes must
//! come back unchanged, or as the expectations file says for a shape this version rewrites.
//! The expectations file also pins what each record means today: its stage, the launch
//! predicates the queue derives from it, and its presence on another boot and on this one.
//! `FASTGATE_WRITE_GOLDEN=1` writes the expectations again after a deliberate change.

use super::MonitorClaim;
use crate::store::LaunchRecord;
use std::fmt::Write as _;
use std::path::Path;

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/launch-v5")
}

fn written(path: &Path, record: &impl serde::Serialize) -> Vec<u8> {
    crate::records::encode(path, record, "written").expect("the record encodes")
}

fn round_trip(out: &mut String, path: &Path, bytes: &[u8], again: &[u8]) {
    if again == bytes {
        out.push_str("  round trip: identical\n");
    } else {
        let _ = writeln!(
            out,
            "  round trip: rewritten as {}",
            String::from_utf8_lossy(again)
        );
    }
    assert!(!again.is_empty(), "{} encodes to nothing", path.display());
}

fn launch(out: &mut String, path: &Path, bytes: &[u8]) {
    let record: LaunchRecord = serde_json::from_slice(bytes).expect("a v5 launch record");
    round_trip(out, path, bytes, &written(path, &record));
    let _ = writeln!(
        out,
        "  stage {:?}, before launch {}, awaiting attachment {}, pending creation {}",
        record.stage,
        record.before_launch(),
        record.awaiting_attachment(),
        record.pending_creation()
    );
    let _ = writeln!(out, "  presence as recorded: {:?}", record.presence());
    let mut here = record.clone();
    if here.boot_id.is_some() {
        here.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    }
    let presence = format!("{:?}", here.presence());
    let boot = crate::store::boot_id().expect("boot ID");
    let _ = writeln!(
        out,
        "  presence on this boot: {}",
        presence.replace(boot, "<this boot>")
    );
}

fn monitor(out: &mut String, path: &Path, bytes: &[u8]) {
    let claim: MonitorClaim = serde_json::from_slice(bytes).expect("a monitor sidecar");
    round_trip(out, path, bytes, &written(path, &claim));
}

fn expectations() -> String {
    let mut entries: Vec<_> = std::fs::read_dir(fixtures())
        .expect("the fixture folder")
        .map(|entry| entry.expect("a fixture").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e == "run" || e == "monitor")
        })
        .collect();
    entries.sort();
    let mut out = String::new();
    for path in entries {
        let bytes = std::fs::read(&path).expect("read the fixture");
        let _ = writeln!(
            out,
            "{}",
            path.file_name().expect("a name").to_string_lossy()
        );
        if path.extension().is_some_and(|e| e == "run") {
            launch(&mut out, &path, &bytes);
        } else {
            monitor(&mut out, &path, &bytes);
        }
    }
    out
}

#[test]
fn every_v5_record_reads_and_writes_back_as_pinned() {
    let path = fixtures().join("expectations.txt");
    let now = expectations();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::write(&path, &now).expect("write the expectations");
        return;
    }
    let committed = std::fs::read_to_string(&path).expect("the committed expectations");
    assert!(
        committed == now,
        "the v5 records no longer read or write back as {} says:\n{now}",
        path.display()
    );
}
