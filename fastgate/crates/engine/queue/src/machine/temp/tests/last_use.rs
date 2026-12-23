//! When a queue's folder goes, and that no run fails because it went.

use super::*;

fn start(folder: &QueueFolder) -> io::Result<TempRun> {
    let owner = Owner::Slice(folder.path().join("gone"));
    let limits = TempLimits::for_memory(8 * MIB);
    TempRun::start(folder.path(), registration(), owner, limits)
}

#[test]
fn the_folder_goes_with_its_last_run_and_never_before() {
    let fixture = fixture();
    let path = fixture.path().join("queue-a");
    let [first, second] = [(), ()].map(|()| QueueFolder::at(path.clone()));
    let runs = [&first, &second].map(|folder| start(folder).expect("a folder made when missing"));
    let [one, two] = runs;
    one.finish().expect("the first run ends");
    drop(first);
    assert!(path.exists(), "the second run is in it");
    two.finish().expect("the second run ends");
    drop(second);
    assert!(!path.exists(), "nothing uses it");
}

#[test]
fn a_run_that_was_killed_keeps_the_folder_until_it_is_swept() {
    let fixture = fixture();
    let folder = QueueFolder::at(fixture.path().join("queue-a"));
    let path = folder.path().to_owned();
    drop(start(&folder).expect("run"));
    drop(folder);
    assert!(path.exists(), "its claim is in it");
    let next = QueueFolder::at(path.clone());
    sweep(&path).expect("sweep");
    drop(next);
    assert!(!path.exists());
}

#[test]
fn runs_that_start_while_others_end_never_fail() {
    let fixture = fixture();
    let path = fixture.path().join("queue-a");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..200 {
                    let folder = QueueFolder::at(path.clone());
                    folder.again().expect("made");
                    sweep(&path).expect("sweep");
                    let run = start(&folder).expect("start");
                    assert!(run.path.join(DATA).is_dir());
                    run.finish().expect("finish");
                }
            });
        }
    });
    assert!(!path.exists());
}
