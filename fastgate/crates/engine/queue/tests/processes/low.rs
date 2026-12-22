//! A run on a machine whose runs give way to other programs: the command and all it starts have a
//! lower priority from their first instruction, and the launcher that watches them keeps its own.

use super::{helper, serial};
use fastgate_queue::Ended;
use fastgate_schedule::{Class, Wait};
use std::path::Path;

/// What a command of `class` finds as its own `nice`, that of a child of its own, that of its
/// launcher, and the CPU weight of the run's slice where it has one.
fn found(root: &Path, class: Class, low: bool) -> (Vec<i32>, Option<String>) {
    let mut q = helper::queue(root);
    q.low = low;
    let mut lease = q
        .admit(helper::request("low", "p", class, 1), Wait::No, &mut |_| {})
        .expect("a lease");
    let (nices, weight) = (root.join("nices"), root.join("weight"));
    let script = format!(
        "{{ ps -o ni= -p $$; sh -c 'ps -o ni= -p $$; :'; ps -o ni= -p $PPID; }} > {}\n\
         at=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)\n\
         while [ \"$at\" != / ]; do case $at in *.slice) break;; esac; at=$(dirname \"$at\"); done\n\
         cat \"$at/cpu.weight\" > {} 2>/dev/null; :",
        nices.display(),
        weight.display(),
    );
    let command = ["/bin/sh".into(), "-c".into(), script.into()];
    let finished = helper::started(lease.launch(&command, |_| {}))
        .wait()
        .expect("settled");
    assert!(
        matches!(finished.ended, Ended::Exited(status) if status.success()),
        "{:?}",
        finished.ended
    );
    let nices = std::fs::read_to_string(nices)
        .expect("the priorities")
        .split_whitespace()
        .map(|nice| nice.parse().expect("a number"))
        .collect();
    let weight = (q.scopes && fastgate_queue::scope::available()).then(|| {
        std::fs::read_to_string(weight)
            .expect("the weight")
            .trim()
            .to_owned()
    });
    (nices, weight)
}

/// This process's own `nice`, which a usual run keeps.
fn own() -> i32 {
    rustix::process::getpriority_process(None).expect("a priority")
}

#[test]
fn a_low_run_gives_way_with_all_it_starts_and_its_launcher_does_not() {
    let _one = serial();
    let low = own().max(10);
    for (class, weight) in [(Class::Suite, "1"), (Class::Edit, "10")] {
        let dir = tempfile::tempdir().expect("temp");
        let (nices, held) = found(dir.path(), class, true);
        assert_eq!(nices, [low, low, own()], "{class:?}");
        assert!(held.is_none_or(|held| held == weight), "{class:?}");
    }
}

#[test]
fn a_usual_run_keeps_the_priority_it_was_started_with() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let (nices, held) = found(dir.path(), Class::Suite, false);
    assert_eq!(nices, [own(); 3]);
    assert!(held.is_none_or(|held| held == "10"));
}
