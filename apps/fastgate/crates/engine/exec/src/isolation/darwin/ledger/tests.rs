use super::*;

fn me() -> Identity {
    Identity::this().expect("this process")
}

fn other(pid: u32) -> Identity {
    Identity {
        pid,
        birth: Birth::Darwin {
            start_sec: 1_765_000_000,
            start_usec: 42,
        },
    }
}

#[test]
fn a_ledger_sits_beside_its_launchs_acknowledgement() {
    assert_eq!(name("run-7", "00ff"), "run-7+00ff.members");
}

#[test]
fn a_written_ledger_names_every_member_and_its_launcher() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join(name("r", "n"));
    assert_eq!(read(&file), Ok(None), "never written");
    let ledger = Ledger::new(&file, me());
    let members = [me(), other(4100)];
    ledger.write(&members).expect("written");
    assert_eq!(read(&file), Ok(Some(members.to_vec())));
    assert_eq!(read_for(&file, &me()), Ok(Some(members.to_vec())));
    assert!(!root.path().join("r+n.members.new").exists());
}

#[test]
fn only_a_ledger_its_launcher_wrote_ties_a_session_to_it() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join(name("r", "n"));
    Ledger::new(&file, other(9))
        .write(&[other(4100)])
        .expect("written");
    assert_eq!(read_for(&file, &me()), Ok(None));
    assert_eq!(read(&file), Ok(Some(vec![other(4100)])));
}

#[test]
fn a_ledger_from_another_boot_names_nobody_and_a_torn_one_proves_nothing() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join(name("r", "n"));
    let earlier = serde_json::json!({
        "boot_id": "00000000-0000-4000-8000-000000000001",
        "launcher": {"pid": 9, "start": [1, 2]},
        "members": [{"pid": 4100, "start": [1, 3]}],
    });
    std::fs::write(&file, earlier.to_string()).expect("an earlier boot's ledger");
    assert_eq!(read(&file), Ok(None));
    std::fs::write(&file, "{").expect("a torn ledger");
    assert!(read(&file).is_err());
    let boot = fastgate_base::process::boot_id().expect("this boot");
    let doubled = serde_json::json!({
        "boot_id": boot,
        "launcher": {"pid": 9, "start": [1, 2]},
        "members": [{"pid": 4100, "start": [1, 3], "ticks": 5}],
    });
    std::fs::write(&file, doubled.to_string()).expect("a member with two births");
    assert!(read(&file).is_err());
}
