use super::*;
use std::time::Duration;

#[test]
fn a_file_written_after_the_moment_is_not_before_it() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = dir.path().join("a.h");
    fs::write(&file, "1").expect("a file");
    std::thread::sleep(Duration::from_millis(20));
    let moment = now(dir.path()).expect("the clock");
    let before = Identity::of(&fs::metadata(&file).expect("its state"));
    assert!(before.settled(moment));
    fs::write(&file, "2").expect("a new text");
    let after = Identity::of(&fs::metadata(&file).expect("its state"));
    assert!(!after.settled(moment));
}

#[test]
fn an_equal_time_is_not_before_and_whole_seconds_leave_room() {
    let at = Time { secs: 10, nanos: 5 };
    assert!(!at.before(at));
    assert!(at.before(Time { secs: 10, nanos: 6 }));
    let whole = Time { secs: 10, nanos: 0 };
    assert!(!whole.before(Time { secs: 12, nanos: 0 }));
    assert!(!whole.before(Time {
        secs: 11,
        nanos: 999
    }));
    assert!(whole.before(Time { secs: 12, nanos: 1 }));
}
