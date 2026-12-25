//! This test binary run again as other processes.

use super::dice::seeds;
use std::process::{Child, Command, Stdio};

const ROLE: &str = "FG_GRAPH_ROLE";

/// What the parent asked of this process, or `None` in the parent.
pub(in crate::tests) fn role() -> Option<String> {
    std::env::var(ROLE).ok()
}

/// A process that runs only `test`, which finds `role` as its [`role`].
pub(in crate::tests) fn start(test: &str, role: &str) -> Kept {
    let program = std::env::current_exe().expect("this program");
    let mut command = Command::new(program);
    command
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(ROLE, role)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    Kept(command.spawn().expect("a child"))
}

/// A child that does not outlive the test.
pub(in crate::tests) struct Kept(pub(in crate::tests) Child);

impl Drop for Kept {
    fn drop(&mut self) {
        // It may have ended already, and then there is nothing to do.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Names the seed when a play ends in a panic.
struct Told(u64);

impl Drop for Told {
    fn drop(&mut self) {
        eprintln!("the seed was {}", self.0);
    }
}

/// How many seeds a test has, and how it deals them out to its processes.
pub(in crate::tests) struct Plays {
    pub(in crate::tests) all: u64,
    /// The fewest that one process plays, for a test that judges what its process saw in all of
    /// them.
    pub(in crate::tests) together: usize,
}

/// Plays the seeds that are asked for in processes side by side. `SQLite` has one lock for the
/// memory of a whole process, so threads would wait for each other. Says whether this process is one
/// of those that played.
pub(in crate::tests) fn each_seed(test: &str, plays: &Plays, mut play: impl FnMut(u64)) -> bool {
    if let Some(role) = role() {
        let share: Vec<usize> = role.split('/').map(|n| n.parse().expect("n")).collect();
        for seed in seeds(plays.all).skip(share[0]).step_by(share[1]) {
            let told = Told(seed);
            play(seed);
            std::mem::forget(told);
        }
        return true;
    }
    // Three tests do this side by side, and others may be at work on the machine too.
    let cores = fastgate_base::threads::own().map_or(4, |n| n.get());
    let deals = (seeds(plays.all).count() / plays.together).max(1);
    let shares = cores.min(10).min(deals);
    let share = |i| start(test, &format!("{i}/{shares}"));
    let children: Vec<Kept> = (0..shares).map(share).collect();
    for mut child in children {
        assert!(child.0.wait().expect("a child").success(), "see above");
    }
    false
}
