use super::*;
use crate::model::RunId;
use crate::{Wait, model::Amount};
use std::process::Command;

#[test]
fn output_activation_drains_the_old_layout_and_fences_its_handles() {
    let dir = tempfile::tempdir().expect("private queue");
    let v1 = Store::at(dir.path()).expect("legacy layout");
    let v2 = v1.activate_jobs().expect("job layout");
    let mut old = super::tests::legacy_queue(&v2.store().unwrap());
    old.limits.disk_floor = Amount::Count(0);
    let req = super::tests::request(RunId::new("old-holder").unwrap(), dir.path());
    let held = old.admit(req, Wait::No, &mut |_| {}).expect("old grant");
    let refused = v2.activate_outputs().expect_err("live old lease");
    assert!(
        refused.cause.contains("format 2 still holds the lease"),
        "{refused}"
    );

    held.release().expect("retire old grant");
    let v3 = v2.activate_outputs().expect("activate funding layout");
    assert_eq!(v3.root(), v1.root().with_file_name(OUTPUT_LEDGER));
    assert!(old.store.admission().is_err());
    assert!(Store::for_launcher(v2.root()).is_err());
    assert_eq!(Store::for_launcher(v3.root()).unwrap().root(), v3.root());
    let req = super::tests::request(RunId::new("new-holder").unwrap(), dir.path());
    let mut new = old;
    new.store = v1.activate_jobs().unwrap().store().unwrap();
    let lease = new.admit(req, Wait::No, &mut |_| {}).expect("routed grant");
    lease.release().expect("retire new grant");
}

#[test]
#[ignore = "requires the pinned fast-gate 0.1.22 binary"]
fn the_released_v2_planner_refuses_the_output_ledger() {
    let binary = std::env::var_os("FG_TEST_OLD_OUTPUT_QUEUE_BIN").expect("pinned 0.1.22");
    let version = Command::new(&binary).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "fast-gate 0.1.22"
    );

    let fixture = tempfile::tempdir().expect("private queue");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(fixture.path())
            .status()
            .unwrap()
            .success()
    );
    let runtime = fixture.path().join("fastgate");
    make_dir(&runtime).unwrap();
    let store = Store::at(&runtime.join("queue")).unwrap();
    let v2 = store.activate_jobs().unwrap();
    let control = old_plan(&binary, fixture.path(), "v2-payload-ran");
    assert!(control.status.success(), "{control:?}");
    assert!(fixture.path().join("v2-payload-ran").is_file());
    v2.activate_outputs().unwrap();
    let run = old_plan(&binary, fixture.path(), "old-payload-ran");
    let diagnostic = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(3), "{diagnostic}");
    assert!(
        diagnostic.contains("outputs") && diagnostic.contains("variant"),
        "{diagnostic}"
    );
    assert!(!fixture.path().join("old-payload-ran").exists());
}

fn old_plan(binary: &std::ffi::OsStr, root: &Path, marker: &str) -> std::process::Output {
    Command::new(binary)
        .env("FASTGATE_PRIVATE_QUEUE", root)
        .env("FASTGATE_HOME", root.join("home"))
        .env_remove(crate::LEASE_ENV)
        .current_dir(root)
        .args([
            "queue",
            "exec",
            "--no-wait",
            "--threads",
            "1",
            "--memory",
            "128MiB",
            "--",
            "touch",
            marker,
        ])
        .output()
        .unwrap()
}
