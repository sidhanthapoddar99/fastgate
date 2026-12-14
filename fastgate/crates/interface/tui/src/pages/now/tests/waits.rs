//! Why a run waits: who holds what it needs, when it may start, and what nobody knows.

use super::{line, with};
use crate::testing::{Stage, story};
use fastgate_status::{QueueView, Status};

/// Two runs of one project hold every thread and use little. Neither has a usual time.
pub(super) fn untimed() -> Status {
    with(|q| {
        q.running.truncate(2);
        for (run, slot) in q.running.iter_mut().zip(["slot-1", "slot-2"]) {
            let tree = format!("/home/dev/projects/harbor/.worktrees/{slot}");
            (run.worktree, run.project) = (tree.into(), "harbor-3c1d2e4f5a6b".into());
            (run.target, run.usual_ms) = ("long".into(), None);
            (run.threads, run.cpu_threads) = (12, Some(1.0));
            (run.memory, run.memory_now) = (4 << 30, Some(12 << 20));
        }
        q.waiting.truncate(1);
        let first = &mut q.waiting[0];
        first.kind = Some("threads".into());
        first.why = "it needs 4 threads and 0 are free".into();
        first.holding = q.running.iter().map(|r| r.run.clone()).collect();
        (first.estimate_ms, first.expected_ms) = (None, None);
    })
}

/// The line of the first waiting run's detail that has this name.
fn said(name: &str, change: impl Fn(&mut QueueView)) -> String {
    let screen = Stage::new(with(change)).screen(120, 40);
    line(&screen, name).trim_start().to_owned()
}

/// The words of the first waiting run's detail under this name, with the lines they wrap onto.
fn told_of(name: &str, change: impl Fn(&mut QueueView)) -> String {
    super::told(&Stage::new(with(change)).screen(120, 40), name)
}

#[test]
fn the_largest_holder_of_what_it_waits_for_stands_first() {
    let first = |kind: &str| {
        said("Held by", |q| {
            q.waiting[0].kind = Some(kind.into());
            (q.running[1].threads, q.running[1].memory) = (12, 1 << 30);
        })
    };
    assert!(first("memory").contains("api in slot-3"));
    assert!(first("threads").contains("gate in slot-4"));
}

#[test]
fn a_small_screen_counts_the_holders_that_it_has_no_row_for() {
    let screen = Stage::new(story()).screen(80, 24);
    let held = super::told(&screen, "Held by");
    assert!(
        held.ends_with("24.0 GiB  ~28s left, and 2 more"),
        "{held}\n{screen}"
    );
    assert!(held.contains("api in slot-3"), "{screen}");
}

#[test]
fn only_the_runs_that_the_queue_names_hold_it_up() {
    let held = told_of("Held by", |q| {
        q.waiting[0].kind = Some("lock".into());
        q.waiting[0].holding = vec![q.running[1].run.clone()];
        q.running[1].holder_alive = false;
    });
    assert!(held.contains("gate in slot-4"), "{held}");
    assert!(held.ends_with("stuck"), "{held}");
    let screen = Stage::new(with(|q| q.waiting[0].holding.clear())).screen(120, 40);
    assert!(!screen.contains("Held by"), "{screen}");
}

#[test]
fn a_start_is_the_earliest_one_or_nobody_knows_it() {
    let starts =
        |estimate: Option<u64>| told_of("Starts  ", |q| q.waiting[0].estimate_ms = estimate);
    assert!(starts(Some(28_000)).contains("in ~28s at the earliest"));
    let soon = starts(Some(0));
    assert!(soon.contains("at any moment: what"), "{soon}");
    let unknown = starts(None);
    assert!(
        unknown.contains("nobody knows: the end of these runs may not free enough"),
        "{unknown}"
    );
    let untimed = Stage::new(untimed()).screen(120, 40);
    assert!(
        super::told(&untimed, "Starts  ").contains("a run that holds it has no usual time yet"),
        "{untimed}"
    );
    assert!(untimed.contains("first waits 48s"), "the tile\n{untimed}");
}

#[test]
fn a_wait_that_the_view_has_no_word_for_shows_the_queues_own() {
    let doc = with(|q| {
        q.waiting[0].kind = Some("a-new-kind".into());
        q.waiting[0].why = "it waits for the moon".into();
    });
    // A small row starts with the queue's words, and the detail has all of them.
    let screen = Stage::new(doc).screen(80, 24);
    assert!(line(&screen, "○").contains("it waits for the"), "{screen}");
    assert!(
        line(&screen, "Why  ").contains("it waits for the moon"),
        "{screen}"
    );
}

#[test]
fn the_words_beside_a_bar_are_whole_and_the_bar_takes_the_rest() {
    let mut stage = Stage::new(untimed());
    for (width, height) in [(80, 24), (120, 40), (160, 48), (200, 60)] {
        stage.styled(width, height);
        stage.press("up up up");
        let screen = stage.screen(width, height);
        assert!(
            super::told(&screen, "Threads  ").contains("1.0 busy of the 12 threads it holds"),
            "{screen}"
        );
        assert!(
            super::told(&screen, "Memory  ").contains("12 MiB of the 4.0 GiB it holds"),
            "{screen}"
        );
    }
    stage.press("?");
    let help = stage.screen(200, 60);
    assert!(
        help.contains("a smaller threads in [target.long]"),
        "{help}"
    );
}

#[test]
fn one_thread_is_no_threads() {
    let doc = with(|q| {
        q.running.truncate(1);
        (q.running[0].threads, q.running[0].cpu_threads) = (1, Some(0.9));
    });
    let mut stage = Stage::new(doc);
    stage.styled(120, 40);
    stage.press("up up up");
    let screen = stage.screen(120, 40);
    assert!(
        super::told(&screen, "Threads  ").contains("0.9 busy of the 1 thread it holds"),
        "{screen}"
    );
}

#[test]
fn the_wait_in_line_is_no_part_of_how_a_run_compares() {
    let mut doc = super::idle();
    if let Some(fastgate_status::Part::Read(c)) = &mut doc.commands {
        let mut like = c.runs[0].clone();
        like.filter = None;
        c.runs = [60_000, 0, 0, 0]
            .into_iter()
            .enumerate()
            .map(|(n, waited_ms)| {
                let mut run = like.clone();
                run.id = format!("run-{n}");
                run.started_ms -= n as i64 * 600_000;
                run.whole_ms = 30_000 + waited_ms;
                if let fastgate_status::Part::Read(parts) = &mut run.parts {
                    parts.waited_ms = waited_ms;
                }
                run
            })
            .collect();
    }
    let screen = Stage::new(doc).screen(120, 40);
    let said = super::told(&screen, "It took");
    assert!(said.contains("1m 30s. It waited 1m 00s of that"), "{said}");
    assert!(said.contains("The rest is as long as usual"), "{said}");
}
