use super::*;
use std::fs;

#[test]
fn kernel_status_binds_namespace_depth_and_refuses_unclassified_fields() {
    let bound = |input| status::Snapshot::parse(input).unwrap().bound;
    let first = bound("TracerPid: 10\nNSpid: 11 12\n");
    assert_eq!(first, bound("TracerPid: 50\nNSpid: 51 52\n"));
    assert_ne!(first, bound("TracerPid: 50\nNSpid: 51\n"));
    let error = status::Snapshot::parse("TracerPid: 10\nUnknownField: 22\n").err();
    assert!(error.unwrap().to_string().contains("UnknownField"));
}

#[test]
fn fingerprint_keeps_umask_and_binds_the_dispositions_at_exec() {
    let bound = |input| status::Snapshot::parse(input).unwrap().bound;
    let first = bound("TracerPid: 10\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 1000\n");
    assert_eq!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 0000\n")
    );
    assert_ne!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0022\nSigIgn: 1000\n")
    );
    assert_ne!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 1001\n")
    );
}

#[test]
fn a_controlling_terminal_changes_the_measured_launch_digest() {
    let proc = task_fixture();
    write_stat(proc.path(), 42, 34816);
    let attached = RecordedLaunchFacts::capture(proc.path(), 42).unwrap();
    write_stat(proc.path(), 42, 0);
    let detached = RecordedLaunchFacts::capture(proc.path(), 42).unwrap();
    assert_ne!(attached.digest(), detached.digest());
    assert!(!attached.no_controlling_terminal());
    assert!(detached.no_controlling_terminal());

    write_stat(proc.path(), 93, i32::MIN);
    let other = RecordedLaunchFacts::capture(proc.path(), 93).unwrap();
    assert_eq!(attached.digest(), other.digest());
    let status = status::Snapshot::read(proc.path()).unwrap();
    let expected = Fingerprint::read(proc.path(), &status, true)
        .unwrap()
        .digest()
        .unwrap();
    assert_eq!(detached.digest(), expected);
}

#[test]
fn invalid_process_stat_gives_no_controlling_terminal_evidence() {
    let proc = task_fixture();
    for text in ["42 (truncated) S 1 2 3", "42 (broken) S 1 bogus 3 0"] {
        fs::write(proc.path().join("stat"), text).unwrap();
        let why = RecordedLaunchFacts::capture(proc.path(), 42).unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::InvalidData);
    }
}

fn write_stat(task: &Path, pid: u32, terminal: i32) {
    fs::write(
        task.join("stat"),
        format!("{pid} (command ) with spaces) S 1 2 3 {terminal} -1 4194304 0\n"),
    )
    .unwrap();
}

fn task_fixture() -> tempfile::TempDir {
    let proc = tempfile::tempdir().unwrap();
    let task = proc.path();
    fs::create_dir(task.join("attr")).unwrap();
    for (path, text) in [
        ("personality", "00000000\n"),
        ("attr/current", "unconfined\n"),
        ("cgroup", "0::/fixture\n"),
        ("status", RECORDED_STATUS),
    ] {
        fs::write(task.join(path), text).unwrap();
    }
    let mut limits = "Limit Soft Limit Hard Limit Units\n".to_owned();
    for (name, units) in LIMIT_ROWS {
        limits.push_str(&format!(
            "{name} unlimited unlimited {}\n",
            units.unwrap_or("")
        ));
    }
    fs::write(task.join("limits"), limits).unwrap();
    proc
}

const RECORDED_STATUS: &str = "TracerPid: 10\n\
NoNewPrivs: 1\nSeccomp: 2\nSeccomp_filters: 1\n\
CapPrm: 0000000000000000\nCapEff: 0000000000000000\nCapAmb: 0000000000000000\n\
CapInh: 0000000000000000\nCapBnd: 0000000000000000\n\
Umask: 0077\nGroups: 1000\nSigBlk: 0\nSigIgn: 0\n\
Uid: 1000 1000 1000 1000\nGid: 1000 1000 1000 1000\n";
