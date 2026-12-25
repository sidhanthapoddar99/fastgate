//! A unit keeps every process started in it, whatever that process does to its environment and
//! whether its parent still runs, and a lease made by a process inside a unit stays inside it.

use super::harness::{
    self, FAKES, Made, ROLE_ENV, SUBJECTS, Subject, Target, alive, ends, folder, made, pid_in,
    shell,
};
use crate::isolation::handle::{Census, Handle, Membership};
use crate::producer::{Ending, Sharing};
use std::path::{Path, PathBuf};

/// A workload whose child clears its environment, starts a grandchild, then waits for `$2` before
/// it exits, so the grandchild outlives every process that carried the unit's variable.
const CLEARED_THEN_ORPHANED: &str = r#"env -i /bin/sh -c 'sleep 150 & echo $! > "$1"; while [ ! -e "$2" ]; do sleep 0.02; done' cleared "$1" "$2"; exit 0"#;

/// A workload whose child clears its environment, starts a grandchild and exits at once.
const ORPHANED_UNSEEN: &str =
    r#"env -i /bin/sh -c 'sleep 150 & echo $! > "$1"' cleared "$1"; exit 0"#;

#[test]
fn a_unit_keeps_a_process_that_cleared_its_environment_after_its_parent_exits() {
    harness::each(
        module_path!(),
        "a_unit_keeps_a_process_that_cleared_its_environment_after_its_parent_exits",
        &SUBJECTS,
        keeps_cleared,
    );
}

fn keeps_cleared(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    seen_then_orphaned(&made, dir.path());
    if matches!(subject, Subject::Fake(_)) {
        // The one case the fake cannot model; the kernel-tracked backends are held to it.
        return;
    }
    orphaned_unseen(&made, dir.path());
}

/// A grandchild with a cleared environment, seen once while its parent runs, is kept after that
/// parent exits.
fn seen_then_orphaned(made: &Made, dir: &Path) {
    let (left, go) = (dir.join("left"), dir.join("go"));
    let running = made.run(dir, CLEARED_THEN_ORPHANED, &[&left, &go]);
    let (pid, leader) = (pid_in(&left), running.id());
    assert_eq!(
        made.membership(made.target.handle(), pid),
        Membership::Member
    );
    assert!(matches!(made.target.census(), Census::Populated { .. }));
    std::fs::write(&go, "").expect("let its parent exit");
    assert_eq!(running.reaped(), Ending::Exited(0));
    assert!(
        harness::comes(|| parent_of(pid) != Some(leader) && !cleared_parent_runs(pid)),
        "the grandchild's parent exited"
    );
    assert!(alive(pid));
    for unit in [made.target.handle(), made.lease.handle()] {
        assert_eq!(made.membership(unit, pid), Membership::Member, "{unit:?}");
    }
    assert!(matches!(made.target.census(), Census::Populated { .. }));
    made.target.end(vec![], Sharing::Exclusive);
    assert!(ends(pid), "retirement ends the grandchild");
}

/// A grandchild with a cleared environment whose parent exited before any census saw it is still
/// in its unit, because the kernel tracks it.
fn orphaned_unseen(made: &Made, dir: &Path) {
    // The first target was stopped, and takes no more work.
    let target = Target::of(&made.lease, 1);
    let unseen = dir.join("unseen");
    let running = target.start(dir, &shell(ORPHANED_UNSEEN, &[&unseen]), &[], &mut |_| {});
    assert_eq!(running.reaped(), Ending::Exited(0));
    let pid = pid_in(&unseen);
    assert!(
        harness::comes(|| !cleared_parent_runs(pid)),
        "the grandchild's parent exited"
    );
    assert_eq!(made.membership(target.handle(), pid), Membership::Member);
    assert!(matches!(target.census(), Census::Populated { .. }));
    target.end(vec![], Sharing::Exclusive);
    assert!(ends(pid), "retirement ends the unseen grandchild");
}

/// The parent of process `pid`.
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    fastgate_base::proc::Stat::parse(&stat)?.parent()
}

/// Whether the parent of `pid` is still the shell that cleared its environment.
fn cleared_parent_runs(pid: u32) -> bool {
    parent_of(pid).is_some_and(|parent| {
        std::fs::read(format!("/proc/{parent}/cmdline"))
            .is_ok_and(|cmdline| cmdline.split(|b| *b == 0).any(|arg| arg == b"cleared"))
    })
}

/// Where the nested process writes what it made, and waits to be told to end.
const SHARED_ENV: &str = "FG_TEST_CONTRACT_NESTED";

#[test]
fn a_lease_made_inside_a_unit_by_another_process_stays_inside_it() {
    harness::each(
        module_path!(),
        "a_lease_made_inside_a_unit_by_another_process_stays_inside_it",
        &FAKES,
        nested_across_processes,
    );
}

fn nested_across_processes(subject: Subject) {
    if std::env::var_os(ROLE_ENV).is_some() {
        return nest_inside(subject);
    }
    let made = made(subject, &[]);
    let shared = folder();
    let test = harness::test_name(
        module_path!(),
        "a_lease_made_inside_a_unit_by_another_process_stays_inside_it",
    );
    let text = |path: &Path| path.to_str().expect("a text path").to_owned();
    let binary = text(&std::env::current_exe().expect("test binary"));
    let args = ["--exact", &test, "--nocapture", "--test-threads", "1"].map(String::from);
    let words = [&[binary][..], &args].concat();
    let env = [
        (harness::SUBJECT_ENV.to_owned(), subject.name()),
        (ROLE_ENV.to_owned(), "nested".to_owned()),
        (SHARED_ENV.to_owned(), text(shared.path())),
    ];
    let running = made.target.start(shared.path(), &words, &env, &mut |_| {});
    let pid = pid_in(&shared.path().join("pid"));
    let (Handle::Fake { id: target }, Handle::Fake { id: lease }) =
        (made.target.handle(), made.lease.handle())
    else {
        panic!("fake units");
    };
    let current = std::fs::read_to_string(shared.path().join("current")).expect("its unit");
    assert_eq!(current.trim(), target.to_string(), "it runs in the target");
    let chain = std::fs::read_to_string(shared.path().join("chain")).expect("its chain");
    assert!(
        chain.starts_with(&format!("/{lease}/{target}/")),
        "the inner lease keeps the outer chain: {chain}"
    );
    for unit in [made.target.handle(), made.lease.handle()] {
        assert_eq!(made.membership(unit, pid), Membership::Member, "{unit:?}");
    }
    std::fs::write(shared.path().join("done"), "").expect("let it end");
    assert_eq!(running.ended(), Ending::Exited(0), "the nested process");
    made.end(running);
}

/// The process inside the target: names the unit it runs in, makes a lease and a target of its
/// own, starts a workload there, and names that workload and the chain it carries.
fn nest_inside(subject: Subject) {
    let shared = PathBuf::from(std::env::var_os(SHARED_ENV).expect("the shared folder"));
    let id = crate::isolation::fake::unit::current().expect("it runs in a fake unit");
    publish(&shared, "current", &id.to_string());
    let inner = made(subject, &[]);
    let dir = folder();
    let started = dir.path().join("started");
    let running = inner.run(
        dir.path(),
        r#"printf %s "$FG_TEST_ISOLATION_UNIT" > "$1.chain"; echo $$ > "$1"; exec sleep 150"#,
        &[&started],
    );
    let pid = pid_in(&started);
    let chain = std::fs::read_to_string(started.with_extension("chain")).expect("the chain");
    publish(&shared, "chain", &chain);
    publish(&shared, "pid", &pid.to_string());
    assert!(
        harness::comes(|| shared.join("done").exists()),
        "told to end"
    );
    inner.end(running);
}

/// Writes `value` to `name` in `dir` whole, so a reader never sees half of it.
fn publish(dir: &Path, name: &str, value: &str) {
    let staged = dir.join(format!("{name}.tmp"));
    std::fs::write(&staged, value).expect("stage");
    std::fs::rename(staged, dir.join(name)).expect("publish");
}
