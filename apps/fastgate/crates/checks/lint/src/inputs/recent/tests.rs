use super::*;
use std::fs::{self, File, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};

#[test]
fn closed_closed_scratch_cannot_hide_a_direct_or_linked_input() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let closed = scratch.join("private");
    fs::create_dir_all(&closed).unwrap();
    let directory = File::open(&closed).unwrap();
    let original = directory.metadata().unwrap().permissions();
    directory
        .set_permissions(Permissions::from_mode(0o000))
        .unwrap();
    if open_directory(CWD, &closed).is_ok() {
        // This user has permission to read through the closed mode.
        directory.set_permissions(original).unwrap();
        return;
    }
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
    };
    let incidental = window.verify(&roots);
    let link = project.path().join("input-link");
    symlink(&closed, link).unwrap();
    let linked = window.verify(&roots);
    roots.tree(closed);
    let direct = window.verify(&roots);
    directory.set_permissions(original).unwrap();

    assert!(!incidental.unwrap());
    for error in [linked.unwrap_err(), direct.unwrap_err()] {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("target/tmp/private"));
    }
}

#[test]
fn searchable_closed_scratch_can_hide_a_named_input() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let hidden = scratch.join("private");
    fs::create_dir_all(&hidden).unwrap();
    let input = hidden.join("fixture");
    fs::write(&input, b"input").unwrap();
    let directory = File::open(&hidden).unwrap();
    let original = directory.metadata().unwrap().permissions();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
    };

    directory
        .set_permissions(Permissions::from_mode(0o300))
        .unwrap();
    let listing = open_directory(CWD, &hidden);
    let known_child = fs::read(&input);
    let scanned = window.verify(&roots);
    directory.set_permissions(original).unwrap();

    assert_eq!(known_child.unwrap(), b"input");
    match listing {
        // A reader using an effective DAC override can still verify the full directory.
        Ok(_) => assert!(!scanned.unwrap()),
        Err(why) => {
            assert_eq!(why, rustix::io::Errno::ACCESS);
            let error = scanned.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("target/tmp/private"));
        }
    }
}

#[test]
fn closed_closed_scratch_directories_still_observe_the_window() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let closed = scratch.join("private");
    fs::create_dir_all(&closed).unwrap();
    let directory = File::open(&closed).unwrap();
    let original = directory.metadata().unwrap().permissions();
    directory
        .set_permissions(Permissions::from_mode(0o000))
        .unwrap();
    let now = std::time::SystemTime::now();
    let deadline = now + std::time::Duration::from_secs(10);
    directory.set_modified(deadline).unwrap();
    let cutoff = deadline.duration_since(std::time::UNIX_EPOCH).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (cutoff.as_secs().try_into().unwrap(), 0),
        threads: 2,
        reader: Reader::current().unwrap(),
    };
    let result = window.verify(&roots);
    directory.set_permissions(original).unwrap();
    let changed = result.unwrap_err();
    assert_eq!(changed.kind(), io::ErrorKind::InvalidData);
    assert!(changed.to_string().contains("target/tmp/private"));
}

#[test]
fn a_stable_dangling_link_supplies_no_input_but_a_missing_root_is_an_error() {
    let project = tempfile::tempdir().unwrap();
    let link = project.path().join("linked");
    std::os::unix::fs::symlink("missing", &link).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
    };
    window.verify(&roots).unwrap();
    roots.tree(link);
    assert!(window.verify(&roots).is_err());
}

#[test]
fn a_temporary_creation_beside_a_dangling_link_changes_its_scanned_namespace() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("missing");
    std::os::unix::fs::symlink(&target, project.path().join("linked")).unwrap();
    // The rest of the fixture must be older than the change being detected.
    let clock = ClockId::RealtimeCoarse;
    let old = clock_gettime(clock);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let threshold = loop {
        let now = clock_gettime(clock);
        if (now.tv_sec, now.tv_nsec) > (old.tv_sec, old.tv_nsec) {
            break (now.tv_sec, now.tv_nsec);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the kernel clock stalled"
        );
        std::thread::yield_now();
    };
    std::fs::write(&target, "").unwrap();
    std::fs::remove_file(&target).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.tree(outside.path().to_owned());
    let window = Window {
        not_before: threshold,
        threads: 2,
        reader: Reader::current().unwrap(),
    };
    assert!(window.verify(&roots).is_err());
}
