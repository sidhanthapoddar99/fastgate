use super::*;
use std::fs as disk;
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;

#[test]
fn an_active_recorder_only_annotates_confirmed_memory_retirement() {
    let exit = Instant::now();
    let activity = Activity {
        last_active: Some(exit - Duration::from_millis(300)),
        observed_exit: Some(exit),
        ..Activity::default()
    };
    for cause in [
        "run memory pressure stayed above 40%",
        "available memory fell to 1 GiB",
        "systemd recorded an OOM kill in the run",
        "an allocation hit the run's hard memory cap (OOM count 1)",
        "the run hit its hard memory cap (2 max events)",
        "the kernel recorded 1 OOM kill(s) in the run; the cause is unknown",
    ] {
        let mut ended = Ended::Retired(cause.into());
        activity.annotate(&mut ended);
        assert_eq!(ended, Ended::Retired(format!("{cause}. {NOTE}")));
    }
    for mut ended in [
        Ended::Exited(ExitStatus::from_raw(0)),
        Ended::Cancelled(Some(ExitStatus::from_raw(15))),
        Ended::Retired("the output exceeded its allocation".into()),
    ] {
        let original = ended.clone();
        activity.annotate(&mut ended);
        assert_eq!(ended, original);
    }
    let stale = Activity {
        last_active: Some(exit - RECENT - Duration::from_millis(1)),
        ..activity
    };
    let mut ended = Ended::Retired("systemd recorded an OOM kill in the run".into());
    let original = ended.clone();
    stale.annotate(&mut ended);
    assert_eq!(ended, original);
}

#[test]
fn an_active_recorder_must_be_under_a_native_scope_and_have_a_separate_verdict() {
    let tree = tempfile::tempdir().unwrap();
    let lease = name::slice_unit(None, &name::component('q', "lease"));
    let nested = name::slice_unit(Some(&lease), &name::component('q', "job"));
    let run = name::slice_unit(Some(&nested), &name::component('r', "run"));
    let target = name::slice_unit(Some(&run), &name::component('t', "0"));
    let scope = format!("{}.scope", name::component('w', &format!("{target}/0")));
    let target_path = tree.path().join(&nested).join(&run).join(&target);
    let scope_path = target_path.join(&scope);
    let recorder = scope_path.join("rust-recorder");
    disk::create_dir_all(&recorder).unwrap();
    recorder_files(&recorder);
    let pin: OwnedFd = disk::File::open(tree.path()).unwrap().into();
    let detect = || {
        let mut remaining = MAX_ENTRIES;
        walk(&pin, &lease, Kind::Lease, &mut remaining, MAX_DEPTH)
    };
    assert!(!detect());

    let verdict = scope_path.join("verdict");
    disk::create_dir(&verdict).unwrap();
    disk::write(verdict.join("memory.oom.group"), "1\n").unwrap();
    assert!(detect());
    assert!(!active_below(&pin, &lease));
    let mut one_entry = 1;
    assert!(!walk(&pin, &lease, Kind::Lease, &mut one_entry, MAX_DEPTH));
    let mut remaining = MAX_ENTRIES;
    assert!(!walk(&pin, &lease, Kind::Lease, &mut remaining, 1));
    disk::write(recorder.join("cgroup.events"), "populated 0\n").unwrap();
    assert!(!detect());
    recorder_files(&recorder);
    disk::write(recorder.join("memory.max"), "max\n").unwrap();
    assert!(!detect());
    recorder_files(&recorder);

    let renamed = target_path.join("unrelated.scope");
    disk::rename(&scope_path, &renamed).unwrap();
    assert!(!detect());
    symlink(&renamed, &scope_path).unwrap();
    assert!(!detect());
}

fn recorder_files(path: &Path) {
    for (name, content) in [
        ("cgroup.events", "populated 1\n"),
        ("memory.max", "268435456\n"),
        ("memory.high", "max\n"),
        ("memory.oom.group", "1\n"),
    ] {
        disk::write(path.join(name), content).unwrap();
    }
}
