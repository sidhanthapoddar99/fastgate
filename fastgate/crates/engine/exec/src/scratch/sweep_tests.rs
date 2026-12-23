//! The sweep retires a run's slice record only on proof, and keeps the rest.

use super::*;
use crate::isolation::unit_name;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};

const NONCE: &str = "1cf5c180-eaf0-4b5f-86f1-08273c423c94";

/// A claimed run folder holding a `pending` record of the run's slice in the lease slice `lease`,
/// stamped with this boot.
fn kept_run(root: &Path, run: &str, lease: &str) -> PathBuf {
    let dir = claimed_run(root, run);
    let name = unit_name::slice_unit(Some(lease), &unit_name::component('r', run));
    let phase = serde_json::json!({"state": "pending"});
    let claim = serde_json::json!({"name": name, "nonce": NONCE, "logical": run, "phase": phase});
    record(&dir, "scope", claim.to_string().as_bytes()).expect("scope record");
    dir
}

#[test]
fn a_sweep_retires_an_overlong_pending_slice_and_keeps_an_unconfirmed_one() {
    const UNANSWERED: &str = "FG_TEST_UNANSWERED_CLAIMS";
    if std::env::var_os(UNANSWERED).is_none() {
        let lost = Rule::any().answer(Answer::Drop);
        let bus = FakeSystemd::start(vec![lost]).expect("fake bus");
        let name = "a_sweep_retires_an_overlong_pending_slice_and_keeps_an_unconfirmed_one";
        let output = bus
            .point(&mut crate::rerun::again(module_path!(), name))
            .env(UNANSWERED, "1")
            .output()
            .expect("sweep without an answer");
        crate::rerun::passed(&output, name);
        return;
    }
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let lease = unit_name::component('q', "lease");
    let deep = format!("{}-{lease}", "a".repeat(unit_name::MAX_UNIT_BYTES));
    let overlong = kept_run(root.path(), "tool_662102_18ecdbd0f1b3f6da_0", &deep);
    let unconfirmed = kept_run(root.path(), "tool_old", &format!("app-{lease}"));
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(
        !overlong.exists(),
        "a slice that was never created kept its record"
    );
    assert!(
        unconfirmed.join("scope").is_file(),
        "an unconfirmed record was retired"
    );
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the kept run: {warnings:?}");
    };
    assert!(
        warning
            .cause
            .contains("kept 1 run it could not retire: run `tool_old`")
    );
    assert!(!warning.cause.contains("tool_662102"), "{}", warning.cause);
}

#[test]
fn a_sweep_removes_a_placement_file_its_gone_writer_left_and_counts_what_it_cannot() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let left = root.path().join(".placing-2rSPFV");
    std::fs::write(&left, "").expect("an interrupted placement's file");
    let foreign = root.path().join(".placing-dirXYZ");
    std::fs::create_dir(&foreign).expect("no placement makes a folder");
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(
        !left.exists(),
        "the sweep kept a placement file whose writer is gone"
    );
    assert!(
        foreign.is_dir(),
        "the sweep removed what no placement makes"
    );
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the entry it kept: {warnings:?}");
    };
    assert!(
        warning
            .cause
            .contains("kept 1 placement entry it could not remove: `.placing-dirXYZ`"),
        "{}",
        warning.cause
    );
}

#[test]
fn a_run_folder_without_a_claim_marker_is_told_and_never_opened() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    // The shape an older fastgate left: its own claim inside, no marker beside it.
    let old = private(&root.path().join("old-shape")).expect("run folder");
    std::fs::write(old.join(CLAIM), "").expect("its own claim only");
    let raw = private(&old.join("producer-old"))
        .expect("producer")
        .join("junit.xml");
    std::fs::write(&raw, "old output").expect("raw output");
    let mut warnings = Vec::new();
    let held = RootLock::take(root.path()).expect("root lock");
    sweep(&held, &mut warnings, open_run).expect("sweep");
    assert!(raw.is_file(), "the sweep opened a folder no marker claims");
    let [warning] = warnings.as_slice() else {
        panic!("one warning for the folder it left: {warnings:?}");
    };
    assert!(
        warning.cause.contains("run `old-shape`")
            && warning
                .cause
                .contains("no fastgate claim, so it is skipped"),
        "{}",
        warning.cause
    );
}

#[test]
fn private_resource_survives_raw_purge_until_run_and_capture_retire() {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let root = tempfile::tempdir_in("/dev/shm").unwrap();
    let run = Scratch::for_test(root.path(), "resource-run");
    let capture = Scratch::for_test(root.path(), "tool_private");
    let raw = run.producer().unwrap().keep();
    let private = run.resource(&capture).unwrap().keep();
    let data = private.join("held");
    std::fs::write(&data, "in use").unwrap();
    let mut helper = Command::new("sh")
        .args(["-c", r#"exec 3< "$1"; printf x; read line"#, "sh"])
        .arg(&data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    helper.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
    let unresolved = capture.path().join("group-pending");
    std::fs::write(&unresolved, "unresolved").unwrap();
    capture.retain_for_recovery();
    drop(capture);
    let borrower = run.path().join("group-borrower");
    run.retain_for_recovery();
    drop(run);
    let check = || {
        let mut warnings = Vec::new();
        sweep_existing(root.path(), &mut warnings, open_run).unwrap();
        data.is_file()
    };
    let held = !raw.exists() && data.exists() && check();
    std::fs::write(&borrower, "unresolved").unwrap();
    drop(helper.stdin.take());
    helper.wait().unwrap();
    std::fs::remove_file(unresolved).unwrap();
    assert!(
        held,
        "private data was purged alongside raw producer output"
    );
    assert!(check(), "a borrower remained unverified");
    std::fs::remove_file(borrower).unwrap();
    assert!(!check(), "both ownership records are settled");
}

#[test]
fn private_resources_retire_in_one_sweep_in_either_directory_order() {
    for capture_first in [false, true] {
        let root = tempfile::tempdir_in("/dev/shm").unwrap();
        let scratch = |name| Scratch::for_test(root.path(), name);
        let (run, capture) = if capture_first {
            let capture = scratch("tool_ended");
            (scratch("ended"), capture)
        } else {
            (scratch("ended"), scratch("tool_ended"))
        };
        let private = run.resource(&capture).unwrap().keep();
        run.retain_for_recovery();
        capture.retain_for_recovery();
        drop((run, capture));
        let mut warnings = Vec::new();
        sweep_existing(root.path(), &mut warnings, open_run).unwrap();
        assert!(
            !private.exists() && warnings.is_empty(),
            "{capture_first}: {warnings:?}"
        );
    }
}
