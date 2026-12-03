use super::*;
use fastgate_tree::AccessMode;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn a_directory_that_can_no_longer_be_entered_cannot_credit_an_enter() {
    let fixture = Fixture::new();
    let dir = fixture.tree.root.join("sub");
    fs::create_dir(&dir).unwrap();
    fixture.tree.settled(Path::new("sub"));
    let facts = Facts::new();
    let units = [unit("chdir", &facts), unit("exists", &facts)];
    for (unit, ask) in units.iter().zip([Ask::ENTER, Ask::EXISTS]) {
        let shape = shape([("sub".into(), ask)]);
        fixture.publish(&shape, fixture.record(&shape, unit, portable()));
    }
    assert!(
        Command::new("/bin/true")
            .current_dir(&dir)
            .status()
            .unwrap()
            .success()
    );
    claim(&fixture.validate(&units).units[0]);
    fs::set_permissions(&dir, Permissions::from_mode(0o644)).unwrap();
    fixture.tree.settled(Path::new("sub"));
    let can_enter = available(Command::new("/bin/true").current_dir(dir).status());
    let batch = fixture.validate(&units);
    assert_eq!(matches!(batch.units[0], Lookup::Hit(_)), can_enter);
    claim(&batch.units[1]);
}

#[test]
fn an_exec_record_requires_effective_execute_access() {
    let fixture = Fixture::new();
    fixture.tree.write("script", b"#!/bin/sh\nexit 0\n");
    let script = fixture.tree.root.join("script");
    fs::set_permissions(&script, Permissions::from_mode(0o600)).unwrap();
    fixture.tree.settled(Path::new("script"));
    let facts = Facts::new();
    let units = [unit("exec", &facts)];
    let shape = shape([("script".into(), Ask::EXEC)]);
    fixture.publish(&shape, fixture.record(&shape, &units[0], portable()));
    assert!(!available(Command::new(script).status()));
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
}

#[test]
fn a_directory_read_record_requires_effective_read_access() {
    let fixture = Fixture::new();
    let fixture_root = fixture.dir.path().to_owned();
    let dir = fixture.tree.root.join("sub");
    fs::create_dir(&dir).unwrap();
    let directory = fs::File::open(&dir).unwrap();
    let restore = RestoreAccess {
        saved: directory.metadata().unwrap().permissions(),
        directory,
    };
    restore
        .directory
        .set_permissions(Permissions::from_mode(0o300))
        .unwrap();
    fixture.tree.settled(Path::new("sub"));
    let facts = Facts::new();
    let units = [unit("open folder", &facts)];
    let shape = shape([("sub".into(), Ask::READ)]);
    fixture.publish(&shape, fixture.record(&shape, &units[0], portable()));
    let can_read = available(fs::read_dir(dir));
    assert_eq!(
        matches!(fixture.validate(&units).units[0], Lookup::Hit(_)),
        can_read
    );
    drop(restore);
    drop(fixture);
    assert!(
        !fixture_root.exists(),
        "the fixture directory should be removed"
    );
}

struct RestoreAccess {
    directory: fs::File,
    saved: Permissions,
}

impl Drop for RestoreAccess {
    fn drop(&mut self) {
        let _ = self.directory.set_permissions(self.saved.clone());
    }
}

fn available<T>(result: std::io::Result<T>) -> bool {
    match result {
        Ok(_) => true,
        Err(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            false
        }
    }
}

#[test]
fn access_x_ok_misses_after_execute_permission_is_removed() {
    let fixture = Fixture::new();
    fixture.tree.write("script", b"#!/bin/sh\nexit 0\n");
    let script = fixture.tree.root.join("script");
    let mode = |bits| {
        fs::set_permissions(&script, Permissions::from_mode(bits)).unwrap();
        fixture.tree.settled(Path::new("script"));
    };
    mode(0o700);
    let facts = Facts::new();
    let units = [unit("access X_OK", &facts), unit("access F_OK", &facts)];
    for (unit, ask) in units
        .iter()
        .zip([Ask::access(AccessMode::EXECUTE), Ask::EXISTS])
    {
        let shape = shape([("script".into(), ask)]);
        fixture.publish(&shape, fixture.record(&shape, unit, portable()));
    }
    for result in &fixture.validate(&units).units {
        claim(result);
    }
    mode(0o600);
    let batch = fixture.validate(&units);
    assert!(matches!(batch.units[0], Lookup::Miss(_)));
    claim(&batch.units[1]);
}
