use super::*;
use crate::input::{InputKind, declared_input};
use std::sync::mpsc;
use std::time::Duration;

/// Two files whose looks each have an answer after 1.3 s, as on a slow disk. Together they take
/// longer than two seconds, and nothing changed, so the pass counts.
#[test]
fn unchanged_files_that_answer_slowly_keep_the_pass() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let kind = InputKind::CompiledBytes;
    let stamps = Stamps::default();
    let (started, held) = mpsc::channel();
    let mut recorded = Vec::new();
    let mut cells = Vec::new();
    for name in ["a", "b"] {
        std::fs::write(root.join(name), name).unwrap();
        let stamp = declared_input(&root, root.join(name), kind).unwrap();
        cells.push((
            stamps.cell(&root, root.join(stamp.key().0), kind),
            stamp.clone(),
        ));
        recorded.push(stamp);
    }
    // Another target's look holds each file's cell while the disk is slow.
    let slow = std::thread::spawn(move || {
        for (cell, stamp) in cells {
            cell.get_or_init(|| {
                let _ = started.send(());
                std::thread::sleep(Duration::from_millis(1300));
                Ok(stamp)
            });
        }
    });
    held.recv().unwrap();
    assert_eq!(verify_artifacts(&root, &stamps, recorded), Ok(()));
    slow.join().unwrap();
}
