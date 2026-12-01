use super::*;
use crate::pressure::Phase;

fn row(tick_ms: u64) -> Sample {
    Sample {
        boot: "fixture".into(),
        at_ms: tick_ms,
        tick_ms,
        memory_available: Some(1_024),
        stall: None,
        trend: Phase::Clear,
        grants: Vec::new(),
        grants_complete: true,
        outside: Vec::new(),
        outside_complete: false,
    }
}

#[test]
fn history_reads_only_complete_rows_and_the_writer_discards_a_partial_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pressure.jsonl");
    assert!(history(&path).unwrap().is_none());
    append(&path, &row(1)).unwrap();
    writable(&path, true)
        .unwrap()
        .write_all(b"{\"boot\":")
        .unwrap();
    let trace = history(&path).unwrap().unwrap();
    assert_eq!(trace.samples, [row(1)]);
    assert!(trace.incomplete_tail);
    append(&path, &row(2)).unwrap();
    let trace = history(&path).unwrap().unwrap();
    assert_eq!(trace.samples, [row(1), row(2)]);
    assert!(!trace.incomplete_tail);
}

#[test]
fn rotation_bounds_the_file_and_keeps_the_latest_rows_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pressure.jsonl");
    let first = row(1);
    let mut line = serde_json::to_vec(&first).unwrap();
    line.push(b'\n');
    let repetitions = HISTORY_BYTES / line.len();
    writable(&path, false)
        .unwrap()
        .write_all(&line.repeat(repetitions))
        .unwrap();
    append(&path, &row(250)).unwrap();
    let trace = history(&path).unwrap().unwrap();
    assert!(trace.samples.len() < repetitions);
    assert_eq!(trace.samples.last(), Some(&row(250)));
    assert_eq!(trace.samples.first(), Some(&first));
    assert!(path.metadata().unwrap().len() <= HISTORY_BYTES as u64);
}

#[test]
fn the_writer_refuses_a_symlink_or_hard_link() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let path = dir.path().join("pressure.jsonl");
    writable(&target, false).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(append(&path, &row(1)).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&target, &path).unwrap();
    assert!(append(&path, &row(1)).is_err());
    assert_eq!(target.metadata().unwrap().len(), 0);
}
