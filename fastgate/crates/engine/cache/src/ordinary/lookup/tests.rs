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

/// One compiled file on a disk that does not answer, in the passes of more targets than there are
/// workers. Each lookup after the first ends at once, and a target without that file keeps its
/// pass.
#[test]
fn a_shared_file_without_an_answer_takes_one_worker_and_not_all() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let kind = InputKind::CompiledBytes;
    let stamps = Arc::new(Stamps::default());
    let stamp = |name: &str| {
        std::fs::write(root.join(name), name).unwrap();
        declared_input(&root, root.join(name), kind).unwrap()
    };
    let (hung, sound) = (stamp("hung"), stamp("sound"));
    let cell = stamps.cell(&root, root.join(hung.key().0), kind);
    let (started, held) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    let answer = hung.clone();
    let disk = std::thread::spawn(move || {
        cell.get_or_init(|| {
            let _ = started.send(());
            let _ = blocked.recv();
            Ok(answer)
        });
    });
    held.recv().unwrap();
    let limit = Duration::from_secs(1);
    let began = std::time::Instant::now();
    for _ in 0..6 {
        let refusal = verify_within(&root, &stamps, vec![hung.clone()], limit).unwrap_err();
        assert!(!refusal.differs, "nobody read the file");
        let why = refusal.why;
        assert!(
            why.contains("hung\" (") && why.contains("no answer in 1 s"),
            "{why}"
        );
    }
    assert!(began.elapsed() < limit * 3, "{:?}", began.elapsed());
    assert_eq!(verify_within(&root, &stamps, vec![sound], limit), Ok(()));
    // The answer that came late counts for the lookups after it.
    drop(release);
    disk.join().unwrap();
    assert_eq!(verify_within(&root, &stamps, vec![hung], limit), Ok(()));
}
