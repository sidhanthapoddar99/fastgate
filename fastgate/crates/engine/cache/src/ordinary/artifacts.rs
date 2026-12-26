//! Verify the compiled and observed files of a graph proof.

use crate::declared::Stamps;
use crate::input::{InputStamp, label, verify_input, verify_shared};
use crate::probe::{self, Ended};
use fastgate_base::bounded_io::read_limit;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

/// Checks what the pass recorded beside its inventory. A compiled input is looked at once per
/// moment, whose stamps `stamps` holds, however many targets' passes name it.
pub(crate) fn verify_artifacts(
    root: &Path,
    stamps: &Stamps,
    artifacts: Vec<InputStamp>,
) -> Result<(), String> {
    verify_within(root, stamps, artifacts, read_limit(None))
}

/// As [`verify_artifacts`], with the time each file has to answer.
fn verify_within(
    root: &Path,
    stamps: &Stamps,
    artifacts: Vec<InputStamp>,
    limit: Duration,
) -> Result<(), String> {
    if artifacts.is_empty() {
        return Ok(());
    }
    let silent = |input: &str| {
        let limit = limit.as_secs();
        format!("{input} could not be rechecked: the file system gave no answer in {limit} s")
    };
    let root = fastgate_base::path::canonical(root)
        .map_err(|error| format!("the input root could not be resolved ({error})"))?;
    let (compiled, own): (Vec<_>, Vec<_>) = artifacts
        .into_iter()
        .partition(|stamp| stamp.key().1.is_compiled());
    let compiled: Vec<_> = compiled
        .into_iter()
        .map(|stamp| {
            let (path, kind) = stamp.key();
            let cell = stamps.cell(&root, root.join(path), kind);
            if stamps.is_silent(&root, root.join(path), kind, &cell) {
                return Err(silent(&label(&stamp)));
            }
            Ok((stamp, cell))
        })
        .collect::<Result<_, String>>()?;
    let own = own.into_iter().map(|stamp| (stamp, None));
    let compiled = compiled
        .into_iter()
        .map(|(stamp, cell)| (stamp, Some(cell)));
    let inputs = Arc::new(own.chain(compiled).collect::<Vec<_>>());
    let place = root.clone();
    let checked = probe::each(&inputs, limit, move |(stamp, cell), until| match cell {
        None => verify_input(&place, stamp, until, SystemTime::now()),
        Some(cell) => verify_shared(&place, stamp, cell, until),
    });
    checked.map_err(|ended| match ended {
        Ended::Refused(why) => why,
        Ended::Silent(None) => silent("the recorded artifacts"),
        Ended::Silent(Some(at)) => {
            let (stamp, shared) = &inputs[at];
            let (path, kind) = stamp.key();
            if shared.is_some() {
                stamps.mark_silent(&root, root.join(path), kind);
            }
            silent(&label(stamp))
        }
        Ended::Unavailable(error) => {
            format!("the recorded artifacts could not be rechecked ({error})")
        }
    })
}

#[cfg(test)]
mod tests {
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
            let why = verify_within(&root, &stamps, vec![hung.clone()], limit).unwrap_err();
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
}
