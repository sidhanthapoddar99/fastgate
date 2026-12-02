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
        outside_tick_ms: None,
    }
}

#[test]
fn history_reads_only_complete_rows_and_the_writer_discards_a_partial_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pressure.jsonl");
    assert!(history(&path, ARCHIVE_BYTES).unwrap().is_none());
    append(&path, &row(1), ARCHIVE_BYTES).unwrap();
    writable(&path, true)
        .unwrap()
        .write_all(b"{\"boot\":")
        .unwrap();
    let trace = history(&path, ARCHIVE_BYTES).unwrap().unwrap();
    assert_eq!(trace.samples, [row(1)]);
    assert!(trace.incomplete_tail);
    append(&path, &row(2), ARCHIVE_BYTES).unwrap();
    let trace = history(&path, ARCHIVE_BYTES).unwrap().unwrap();
    assert_eq!(trace.samples, [row(1), row(2)]);
    assert!(!trace.incomplete_tail);
}

#[test]
fn a_corrupt_complete_row_preserves_the_rest_of_the_trace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pressure.jsonl");
    append(&path, &row(1), ARCHIVE_BYTES).unwrap();
    writable(&path, true)
        .unwrap()
        .write_all(b"corrupt\n")
        .unwrap();
    append(&path, &row(2), ARCHIVE_BYTES).unwrap();
    writable(&path, true)
        .unwrap()
        .write_all(b"partial")
        .unwrap();

    let trace = history(&path, ARCHIVE_BYTES).unwrap().unwrap();
    assert_eq!(trace.samples, [row(1), row(2)]);
    assert_eq!(trace.skipped_rows, 1);
    assert!(trace.incomplete_tail);
}

#[test]
fn rotation_bounds_the_file_and_keeps_the_latest_rows_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pressure.jsonl");
    let first = row(1);
    let mut line = serde_json::to_vec(&first).unwrap();
    line.push(b'\n');
    let repetitions = ARCHIVE_BYTES / line.len();
    writable(&path, false)
        .unwrap()
        .write_all(&line.repeat(repetitions))
        .unwrap();
    append(&path, &row(250), ARCHIVE_BYTES).unwrap();
    let trace = history(&path, ARCHIVE_BYTES).unwrap().unwrap();
    assert!(trace.samples.len() < repetitions);
    assert_eq!(trace.samples.last(), Some(&row(250)));
    assert_eq!(trace.samples.first(), Some(&first));
    assert!(path.metadata().unwrap().len() <= ARCHIVE_BYTES as u64);
}

#[test]
fn the_writer_refuses_a_symlink_or_hard_link() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let path = dir.path().join("pressure.jsonl");
    writable(&target, false).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(append(&path, &row(1), ARCHIVE_BYTES).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&target, &path).unwrap();
    assert!(append(&path, &row(1), ARCHIVE_BYTES).is_err());
    assert_eq!(target.metadata().unwrap().len(), 0);
}

#[test]
fn the_overview_keeps_hours_and_the_archive_bounds_a_day_of_writes() {
    let mut sample = row(10_000);
    sample.grants = (0..30)
        .map(|i| crate::pressure::GrantMemory {
            run: format!("fixture-worker-{i}"),
            registration: i,
            memory_current: Some(1 << 30),
        })
        .collect();
    sample.outside = (0..8)
        .map(|i| crate::pressure::OutsideMemory {
            cgroup: format!(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/editor-{i}.scope"
            ),
            memory_current: 4 << 30,
        })
        .collect();
    let row_bytes = serde_json::to_vec(&sample).unwrap().len() + 1;
    let minimum_seconds = (OVERVIEW_BYTES / 2 / row_bytes) * 10;
    assert!(minimum_seconds >= 6 * 60 * 60, "{minimum_seconds}s");
    let worst_seconds = (OVERVIEW_BYTES / 2 / COMPACT_ROW_BYTES) * 10;
    assert!(worst_seconds >= 2 * 60 * 60, "{worst_seconds}s");
    let payload = 144 * COMPACT_ROW_BYTES;
    let compact_every = ARCHIVE_BYTES / 2 - COMPACT_ROW_BYTES;
    let rotations = payload / compact_every + 1;
    let daily_bytes = payload + rotations * (ARCHIVE_BYTES / 2 + COMPACT_ROW_BYTES);
    assert!(daily_bytes <= 3 << 20, "{daily_bytes} bytes/day");
}

#[test]
fn an_oversized_durable_row_keeps_the_host_reading_without_repeating_all_grants() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive.jsonl");
    let mut sample = row(10);
    sample.grants = (0..128)
        .map(|i| crate::pressure::GrantMemory {
            run: format!("{i:064}"),
            registration: i,
            memory_current: Some(4 << 30),
        })
        .collect();
    append(&archive, &sample, ARCHIVE_BYTES).unwrap();
    let saved = history(&archive, ARCHIVE_BYTES)
        .unwrap()
        .unwrap()
        .samples
        .remove(0);
    assert_eq!(saved.memory_available, sample.memory_available);
    assert!(!saved.grants_complete);
    assert!(saved.grants.is_empty());
}
