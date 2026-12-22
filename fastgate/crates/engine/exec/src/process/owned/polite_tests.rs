use super::super::linux::{own, stop_everything};
use super::{Left, Looks, ask_all};
use crate::isolation::group::tree::Look;
use crate::rerun;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn look(live: &[u32], ended: &[u32]) -> Look {
    Look {
        live: live.iter().copied().collect(),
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

#[test]
fn nothing_is_asked_or_looked_for_after_the_deadline() {
    let looked = RefCell::new(0);
    let asked = RefCell::new(Vec::new());
    let deadline = Instant::now() + Duration::from_millis(100);
    let missed = ask_all(
        deadline,
        || {
            *looked.borrow_mut() += 1;
            BTreeSet::from([1, 2, 3])
        },
        |pid| {
            asked.borrow_mut().push(pid);
            std::thread::sleep(Duration::from_millis(150));
            false
        },
    );
    assert_eq!((looked.into_inner(), asked.into_inner()), (1, vec![1]));
    assert_eq!(missed, BTreeSet::from([1]));
}

#[test]
fn a_process_forked_before_its_parent_was_asked_is_asked_too() {
    let mut lists = [vec![1], vec![1, 2], vec![2]].into_iter();
    let mut asked = Vec::new();
    ask_all(
        Instant::now() + Duration::from_secs(30),
        || {
            lists
                .next()
                .expect("no look after nobody new")
                .into_iter()
                .collect()
        },
        |pid| {
            asked.push(pid);
            true
        },
    );
    assert_eq!(asked, [1, 2]);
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

/// Stops a run without a slice whose one child is in no register of the run. Its owner collects
/// the exit `late` after the child ended. The whole stop must prove the child gone.
fn stops(dir: &Path, script: &str, late: Duration) -> Duration {
    own(None);
    let mut command = Command::new("sh");
    command.args(["-c", script]).current_dir(dir);
    let mut child = fastgate_base::reaper::spawn(&mut command).expect("a child");
    let ready =
        crate::isolation::poll::wait(Duration::from_secs(10), || dir.join("ready").exists());
    assert!(ready, "the child never started");
    let pid = rustix::process::Pid::from_child(&child);
    let owner = std::thread::spawn(move || {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        let _ = waitid(WaitId::Pid(pid), ended);
        std::thread::sleep(late);
        child.wait().expect("collected");
    });
    let began = Instant::now();
    assert_eq!(stop_everything(), Ok(()));
    let took = began.elapsed();
    owner.join().expect("the owner");
    took
}

#[test]
fn a_stop_asks_a_child_that_runs_beside_the_slice() {
    alone("a_stop_asks_a_child_that_runs_beside_the_slice", |dir| {
        let script = "trap 'echo > asked; exit' TERM; echo > ready; sleep 30 & wait";
        let took = stops(dir, script, Duration::ZERO);
        assert!(dir.join("asked").exists(), "it was killed and never asked");
        assert!(took < Duration::from_secs(5), "took {took:?}");
    });
}

#[test]
fn a_stop_does_not_spend_its_grace_on_an_ended_child() {
    alone("a_stop_does_not_spend_its_grace_on_an_ended_child", |dir| {
        let took = stops(dir, "echo > ready; sleep 0.3", Duration::from_secs(2));
        assert!(took < Duration::from_secs(5), "took {took:?}");
    });
}
