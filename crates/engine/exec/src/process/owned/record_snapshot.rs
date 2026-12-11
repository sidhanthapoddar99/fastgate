//! The exact bytes a run leaves in its scratch folder for recovery: a producer's group record and
//! the run slice's ownership claim, pinned in `record_snapshot.txt` with their live values masked:
//! the boot ID, the producer's process ID and start, and the claim's random nonce.
//! `FASTGATE_WRITE_GOLDEN=1` writes the file again after a deliberate change.

use super::record_group;
use crate::isolation::systemd::scope::RunSlice;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

fn masked(bytes: &[u8], live: &[(&str, &str)]) -> String {
    let mut text = String::from_utf8(bytes.to_vec()).expect("a text record");
    for (value, mask) in live {
        if !value.is_empty() {
            text = text.replace(value, mask);
        }
    }
    text
}

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .expect("the boot ID")
        .trim()
        .to_owned()
}

fn snapshot() -> String {
    let scratch = tempfile::tempdir().expect("a scratch folder");
    let mut sleeper = Command::new("/bin/sleep");
    sleeper.arg("30").process_group(0);
    let mut child = fastgate_base::reaper::spawn(&mut sleeper).expect("a producer");
    let pid = child.id();
    let recorded = record_group(pid as i32, Some(scratch.path()));
    let _ = child.kill();
    let _ = child.wait();
    recorded.expect("the group record");
    let group = std::fs::read(scratch.path().join(format!("group-{pid}"))).expect("read it");
    let start = String::from_utf8_lossy(&group)
        .lines()
        .last()
        .and_then(|line| line.split(' ').nth(2).map(str::to_owned))
        .expect("a start");
    let boot = boot_id();
    let mut out = String::from("== producer group record\n");
    out.push_str(&masked(
        &group,
        &[
            (&boot, "<boot>"),
            (&format!("{pid} {pid} {start}"), "<pid> <pid> <start>"),
        ],
    ));
    let slice = RunSlice::fixture(
        "20261210-0000-fixture",
        "app-qfixture",
        Path::new("/sys/fs/cgroup/fixture-manager/app.slice"),
    );
    let scratch = crate::scratch::Scratch::for_test(scratch.path(), "20261210-0000-fixture");
    scratch
        .record_slice(slice.claim())
        .expect("the slice claim");
    let claim = std::fs::read(scratch.path().join("scope")).expect("read the claim");
    let nonce = slice.claim().nonce().to_owned();
    out.push_str("\n== run slice claim\n");
    out.push_str(&masked(&claim, &[(&boot, "<boot>"), (&nonce, "<nonce>")]));
    out.push('\n');
    out
}

#[test]
fn a_run_records_its_producers_and_slice_in_the_pinned_bytes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/process/owned/record_snapshot.txt");
    let now = snapshot();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::write(&path, &now).expect("write the snapshot");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|why| {
        panic!(
            "no record snapshot ({}): {why}. Record it on unchanged code with \
             FASTGATE_WRITE_GOLDEN=1",
            path.display()
        )
    });
    assert!(
        committed == now,
        "the records a run leaves changed from {}:\n{now}",
        path.display()
    );
}
