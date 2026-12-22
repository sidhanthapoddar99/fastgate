//! The darwin producer through the neutral drain on a real macOS kernel: the drain hands the
//! exited leader back unreaped, and only its release, after the group was shown empty, reaps it.

use crate::isolation::darwin::producer::{Groups, unreaped};
use crate::process::drain::{self, Limits};
use crate::producer::{Gate, Producer, Spec, Stream, reap};
use std::time::{Duration, Instant};

fn started(groups: &Groups, script: &str, cwd: &std::path::Path) -> Producer {
    let argv = ["/bin/sh".to_string(), "-c".into(), script.into()];
    let spec = Spec {
        argv: &argv,
        env: Vec::new(),
        unexported: &[],
        removed: &[],
        isolated: false,
        low: false,
        cwd,
        marker: cwd.join("unused-marker"),
    };
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &spec,
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    Producer {
        leader: started.leader.into(),
        out: started.stdout.map(|s| Box::new(s) as Stream),
        err: started.stderr.map(|s| Box::new(s) as Stream),
        placing: Duration::ZERO,
    }
}

#[test]
fn the_drain_returns_the_exited_leader_unreaped_and_its_release_reaps_it() {
    let root = tempfile::tempdir().expect("fixture");
    let groups = Groups::new(None, Duration::from_secs(2));
    let producer = started(&groups, "echo hello; exit 4", root.path());
    let pid = producer.id();
    let mut lines = Vec::new();
    let limits = Limits {
        cap: Some(Duration::from_secs(20)),
        grace: Duration::from_secs(2),
    };
    let drained = drain::wait(
        producer,
        &limits,
        Instant::now(),
        &mut |line| lines.push(line.to_owned()),
        &mut |_| {},
        &mut || false,
    )
    .expect("drained");
    assert_eq!(drained.exit, Some(4));
    assert_eq!(lines, ["hello\n"]);
    assert!(
        unreaped(pid),
        "the drain reaped the leader, so its group's number could name other work"
    );
    let exited = drained.child.expect("the exited leader comes back");
    let retired = groups.retire(vec![exited]);
    assert_eq!(
        retired.retire,
        crate::process::Retire::Clean,
        "{:?}",
        retired.fault
    );
    assert!(!unreaped(pid), "the release reaps the leader");
}

#[test]
fn a_leader_whose_group_still_runs_is_kept_unreaped_by_its_release() {
    let root = tempfile::tempdir().expect("fixture");
    let groups = Groups::new(None, Duration::from_secs(2));
    let producer = started(&groups, "sleep 30 & sleep 0.2; exit 0", root.path());
    let pid = producer.id();
    let limits = Limits {
        cap: Some(Duration::from_secs(20)),
        grace: Duration::from_millis(200),
    };
    let drained = drain::wait(
        producer,
        &limits,
        Instant::now(),
        &mut |_| {},
        &mut |_| {},
        &mut || false,
    )
    .expect("drained");
    let exited = drained.child.expect("the exited leader comes back");
    assert!(reap(exited).is_err(), "a release before the census reaped");
    assert!(unreaped(pid), "the leader of a live group was reaped");
    groups.kill().expect("killed");
    let retired = groups.retire(Vec::new());
    assert_eq!(
        retired.retire,
        crate::process::Retire::Clean,
        "{:?}",
        retired.fault
    );
    assert!(!unreaped(pid), "the retirement reaps the leader");
}
