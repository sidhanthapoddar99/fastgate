use super::super::linux::{own, stop_within};
use super::{Left, Looks, Tree, stop_tree, stop_until};
use crate::isolation::group::tree::Look;
use crate::rerun;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn look(live: &[u32], ended: &[u32]) -> Look {
    Look {
        live: live.to_vec(),
        ended: ended.iter().copied().collect(),
        whole: true,
    }
}

/// The parent 10 forked 11 and ended while the first look ran, so that look missed 11.
#[test]
fn a_helper_forked_during_a_look_keeps_its_grace() {
    let mut looks = Looks::default();
    assert_eq!(looks.settle(look(&[], &[10])), Left::Unsure);
    assert_eq!(looks.settle(look(&[11], &[10])), Left::Running);
    assert_eq!(looks.settle(look(&[], &[10, 11])), Left::Unsure);
    assert_eq!(looks.settle(look(&[], &[10, 11])), Left::Nothing);
}

/// The helper itself ended between the looks: it ran after the first one, so it may have forked.
#[test]
fn a_child_the_last_look_did_not_see_ended_needs_another_look() {
    let mut looks = Looks::default();
    assert_eq!(looks.settle(look(&[], &[10])), Left::Unsure);
    assert_eq!(looks.settle(look(&[], &[10, 11])), Left::Unsure);
    assert_eq!(looks.settle(look(&[], &[11])), Left::Nothing);
}

/// The kernel still counts a child when these are asked, so a look that shows none proves nothing.
#[test]
fn a_look_that_is_partial_or_shows_no_child_settles_nothing() {
    let mut looks = Looks::default();
    let partial = || Look {
        whole: false,
        ..look(&[], &[10])
    };
    for unsure in [
        look(&[], &[10]),
        partial(),
        look(&[], &[10]),
        look(&[], &[]),
    ] {
        assert_eq!(looks.settle(unsure), Left::Unsure);
    }
    assert_eq!(looks.settle(look(&[], &[10])), Left::Unsure);
}

enum Seen {
    Look(Look),
    /// The slice, or a registered child, still runs.
    Busy,
}

/// A tree that shows `before` ahead of the signal and `after` behind it, one at a time.
struct Scripted {
    before: Option<Seen>,
    after: std::vec::IntoIter<Seen>,
    asked: bool,
}

impl Tree for Scripted {
    fn left(&mut self, looks: &mut Looks) -> Left {
        let seen = self.before.take().or_else(|| self.after.next());
        match seen.expect("a look after the tree was settled") {
            Seen::Look(look) => looks.settle(look),
            Seen::Busy => looks.running(),
        }
    }

    fn ask(&mut self) -> bool {
        assert!(self.before.is_none(), "asked before the first look");
        !std::mem::replace(&mut self.asked, true)
    }

    fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn wait(&mut self, _: Duration) -> bool {
        true
    }
}

/// Runs the stop loop over the script, and gives how many looks it left unused.
fn unused(before: Seen, after: Vec<Seen>) -> usize {
    let mut tree = Scripted {
        before: Some(before),
        after: after.into_iter(),
        asked: false,
    };
    assert!(stop_until(&mut tree));
    tree.after.len()
}

/// The first look missed 11, which the signal then reached. It forked 12 during the next look and
/// was collected, so that look shows only 10 again, and 12 still runs.
#[test]
fn a_look_from_before_the_signal_settles_nothing_after_it() {
    let after = vec![
        Seen::Look(look(&[], &[10])),
        Seen::Look(look(&[12], &[10])),
        Seen::Look(look(&[], &[10])),
        Seen::Look(look(&[], &[10])),
    ];
    assert_eq!(unused(Seen::Look(look(&[], &[10])), after), 0);
}

#[test]
fn a_look_from_before_the_slice_was_busy_settles_nothing_after_it() {
    let after = vec![
        Seen::Look(look(&[], &[10])),
        Seen::Busy,
        Seen::Look(look(&[], &[10])),
        Seen::Look(look(&[], &[10])),
    ];
    assert_eq!(unused(Seen::Busy, after), 0);
}

const ALONE: &str = "FASTGATE_STOP_TEST";

/// Runs `case` in a process of its own, because a stop signals every child of its process.
fn alone(name: &str, case: impl FnOnce(&Path)) {
    if let Some(dir) = std::env::var_os(ALONE) {
        return case(Path::new(&dir));
    }
    let dir = tempfile::tempdir().expect("a folder");
    let output = rerun::again(module_path!(), name)
        .env(ALONE, dir.path())
        .output()
        .expect("the test binary runs");
    rerun::passed(&output, name);
}

fn sh(dir: &Path, script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]).current_dir(dir);
    command
}

/// How long what a stop asked may take here. A full machine needs far more than the few seconds of a
/// real stop, and a stop that waits for nothing takes it whole.
const GRACE: Duration = Duration::from_secs(60);

/// Stops a run without a slice whose one child is in no register of the run. The whole stop must prove
/// the child gone.
fn stops(dir: &Path, command: Command) -> Duration {
    let owner = owned(dir, command, || {});
    let began = Instant::now();
    assert_eq!(stop_within([GRACE; 2]), Ok(()));
    let took = began.elapsed();
    owner.join().expect("the owner");
    took
}

/// Starts `command` for a run without a slice, in no register of the run, and waits until it is ready.
/// Its owner collects the exit once the child ended and `free` returned.
fn owned(
    dir: &Path,
    mut command: Command,
    free: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    // As a worker does, so a child whose parent ends first stays below this process.
    crate::isolation::group::tree::become_subreaper().expect("a subreaper");
    own(None);
    let mut child = fastgate_base::reaper::spawn(&mut command).expect("a child");
    let ready =
        crate::isolation::poll::wait(Duration::from_secs(60), || dir.join("ready").exists());
    assert!(ready, "the child never started");
    let pid = rustix::process::Pid::from_child(&child);
    std::thread::spawn(move || {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        let _ = waitid(WaitId::Pid(pid), ended);
        free();
        child.wait().expect("collected");
    })
}

#[test]
fn a_stop_asks_a_child_that_runs_beside_the_slice() {
    alone("a_stop_asks_a_child_that_runs_beside_the_slice", |dir| {
        // The shell's child says it is ready itself, once it runs a program of its own: a signal
        // that comes between its fork and that start goes to the trap it still has from its
        // parent, and is lost.
        let script = "trap 'echo > asked; exit' TERM; \
                      sh -c 'echo > ready; exec sleep 150' & wait";
        let took = stops(dir, sh(dir, script));
        assert!(dir.join("asked").exists(), "it was killed and never asked");
        assert!(took < GRACE, "took {took:?}");
    });
}

#[test]
fn a_stop_leaves_the_programs_of_a_clean_up_alone() {
    alone("a_stop_leaves_the_programs_of_a_clean_up_alone", |dir| {
        let script = "trap 'sleep 0.5 && echo > cleaned; exit' TERM; \
                      sleep 150 & echo > ready; wait";
        stops(dir, sh(dir, script));
        assert!(dir.join("cleaned").exists(), "its `sleep` was asked to end");
    });
}

/// What the fastgate between a stop and a script does once it is asked to end.
const BETWEEN: &str = "FASTGATE_STOP_TEST_BETWEEN";

/// The process between a stop and the script: this program again, which catches `SIGTERM`.
fn between(dir: &Path, how: &str) {
    let ended = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    match how {
        "asks" => crate::process::owned::install().expect("a watcher"),
        _ => signal_hook::flag::register(signal_hook::consts::SIGTERM, ended.clone())
            .map(drop)
            .expect("a handler"),
    }
    own(None);
    let script = "trap 'echo term >> asked; sleep 0.5 && echo cleaned >> asked' TERM; \
                  echo > ready; until grep -qs cleaned asked; do sleep 0.1; done";
    let mut command = Command::new("sh");
    command.args(["-c", script]).current_dir(dir);
    fastgate_base::reaper::spawn(&mut command).expect("the script");
    while !ended.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // It outlives the search that asked it, so only a later one can find what it leaves.
    std::thread::sleep(Duration::from_millis(500));
    std::process::exit(0);
}

/// Either way the script is asked once and can clean up.
#[test]
fn a_stop_asks_another_fastgate_and_what_that_one_leaves_behind() {
    let name = "a_stop_asks_another_fastgate_and_what_that_one_leaves_behind";
    alone(name, |dir| {
        if let Ok(how) = std::env::var(BETWEEN) {
            return between(dir, &how);
        }
        for how in ["asks", "leaves"] {
            let dir = dir.join(how);
            std::fs::create_dir(&dir).expect("a folder");
            let mut command = rerun::again(module_path!(), name);
            command.env(ALONE, &dir).env(BETWEEN, how);
            stops(&dir, command);
            let asked = std::fs::read_to_string(dir.join("asked")).unwrap_or_default();
            assert_eq!(asked, "term\ncleaned\n", "{how}");
        }
    });
}

/// The shell ends and leaves a child that it started after it was asked, so nobody asked that one.
#[test]
fn a_stop_asks_a_child_that_an_asked_process_left_behind() {
    alone(
        "a_stop_asks_a_child_that_an_asked_process_left_behind",
        |dir| {
            std::fs::write(
                dir.join("late.sh"),
                "trap 'echo > asked; exit' TERM; sleep 150 & echo > up; wait",
            )
            .expect("a script");
            let script = "trap 'sh late.sh & until [ -e up ]; do sleep 0.01; done; exit' TERM; \
                          sleep 150 & echo > ready; wait";
            let took = stops(dir, sh(dir, script));
            assert!(dir.join("asked").exists(), "it was killed and never asked");
            assert!(took < GRACE, "took {took:?}");
        },
    );
}

/// The owner collects the ended child only once the stop is through with it, and the stop says itself
/// when its grace ran out.
#[test]
fn a_stop_does_not_spend_its_grace_on_an_ended_child() {
    alone("a_stop_does_not_spend_its_grace_on_an_ended_child", |dir| {
        let (through, wait) = std::sync::mpsc::channel::<()>();
        let command = sh(dir, "echo > ready; sleep 0.3");
        let owner = owned(dir, command, move || {
            let _ = wait.recv();
        });
        assert!(stop_tree(None, [GRACE; 2]), "it waited");
        drop(through);
        assert_eq!(stop_within([GRACE; 2]), Ok(()));
        owner.join().expect("the owner");
    });
}
