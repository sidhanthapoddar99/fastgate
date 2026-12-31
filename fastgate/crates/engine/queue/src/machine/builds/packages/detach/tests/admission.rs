use super::*;
use crate::builds::idle_for_admission;
use fastgate_base::bounded_io;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

fn publish(ram: &Path, disk: &Path, _: &AtomicU64) -> io::Result<packages::Publish> {
    let dest = disk.join(ram.file_name().unwrap());
    let wait = disk.join("wait");
    fs::write(disk.join("started"), "")?;
    Ok(Box::new(move || {
        if wait.exists() {
            let _released = FileLock::exclusive(File::open(wait)?)?;
        } else {
            fastgate_base::stop::ask();
        }
        fs::write(dest, "saved")
    }))
}

fn block_until_deadline(pair: &Pair, retry: bool) {
    let stall = FileLock::exclusive(File::create(pair.root.path().join("wait")).unwrap()).unwrap();
    let pin = File::open(pair.old.join("pin")).unwrap();
    let mut running = std::sync::Weak::new();
    let mut request =
        || idle_for_admission(&pair.current.store, UNIT, None, Some(publish), &mut running);
    let end = Instant::now() + Duration::from_millis(500);
    assert!(!bounded_io::within(Some(end), &mut request));
    assert!(pair.root.path().join("started").exists());
    let duplicate = retry && request();
    drop(stall);
    let _finished = FileLock::exclusive(pin).unwrap();
    assert!(!duplicate, "a second poll evicted another checkout");
}

#[test]
fn a_second_poll_cannot_start_another_reclaim_while_publication_finishes() {
    let pair = Pair::with_threshold(Some("0"));
    let mut entry = disk::entry(&pair.old, &pair.current.boot).unwrap();
    entry.used_at = 1;
    disk::save(&pair.old, &entry).unwrap();
    let other = pair.root.path().join("other");
    fs::create_dir(&other).unwrap();
    let later = crate::builds::fixture_idle(&pair.current.store, &other, 65536);
    block_until_deadline(&pair, true);
    assert!(pair.root.path().join("lib").exists());
    assert!(!pair.old.exists());
    assert!(later.is_file());
}

fn only_the_started_unit_finished(pair: &Pair) {
    assert!(pair.root.path().join("test").exists());
    assert!(!pair.old.join("target/workspace/test").exists());
    assert!(
        !pair.root.path().join("lib").exists(),
        "saved past the stop"
    );
    assert!(pair.old.join("target/workspace/lib/object").exists());
}

#[test]
fn the_admission_deadline_stops_saving_between_units() {
    let pair = siblings();
    block_until_deadline(&pair, false);
    only_the_started_unit_finished(&pair);
}

#[test]
fn a_user_stop_finishes_only_the_current_unit() {
    // A stop lasts for the rest of the process.
    const CHILD: &str = "FG_TEST_STOP_RAM_SAVE";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("a_user_stop_finishes_only_the_current_unit")
            .arg("--nocapture")
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let pair = siblings();
    let pin = File::open(pair.old.join("pin")).unwrap();
    idle_for_admission(
        &pair.current.store,
        UNIT,
        None,
        Some(publish),
        &mut Default::default(),
    );
    let _finished = FileLock::exclusive(pin).unwrap();
    only_the_started_unit_finished(&pair);
}
