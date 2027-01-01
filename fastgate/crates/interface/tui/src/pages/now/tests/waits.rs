//! Why a run waits: who holds what it needs, when it may start, and what nobody knows.

use super::{line, with};
use crate::testing::{Stage, story};
use fastgate_base::allowance::{HeldBack, ThreadUse};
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
        q.waiting[0].kind = Some("slot".into());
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
        let screen = stage.screens(width, height);
        assert!(
            super::told(&screen, "Threads  ").contains("1.0 busy, 12 allowed now"),
            "{screen}"
        );
        assert!(
            super::told(&screen, "Memory       ").contains("12 MiB in use, 4.0 GiB allowed now"),
            "{screen}"
        );
    }
    stage.press("?");
    let help = stage.screen(200, 60);
    assert!(help.contains("`parallel: false` for long"), "{help}");
}

/// A run that keeps more threads busy than it is allowed beside one that uses few of many.
#[test]
fn busy_and_allowed_are_two_numbers_and_the_details_say_the_same_of_them() {
    let doc = with(|q| {
        q.waiting.clear();
        q.running.truncate(2);
        let numbers = [(8, 8.8, 24), (16, 5.5, 24)];
        for (run, (threads, cores, most)) in q.running.iter_mut().zip(numbers) {
            (run.threads, run.cpu_threads) = (threads, Some(cores));
            run.threads_max = Some(most);
            run.start_reason = None;
            run.thread_use = Some(ThreadUse {
                maximum: most,
                held_back_by: Some(HeldBack::OtherRuns),
                ..ThreadUse::default()
            });
        }
    });
    let mut stage = Stage::new(doc);
    stage.styled(180, 48);
    let wide = stage.screen(180, 48);
    assert!(line(&wide, "MEMORY").contains(" BUSY THREADS  "), "{wide}");
    assert!(
        line(&wide, "slot-3    ● Agy").contains(" 8.8 of 8  "),
        "{wide}"
    );
    assert!(
        line(&wide, "slot-4    ● Claude").contains(" 5.5 of 16  "),
        "{wide}"
    );
    stage.press("up up");
    let told = stage.screens(120, 40);
    for (name, said) in [
        (
            "Threads  ",
            "8.8 busy, 8 allowed now, 24 maximum, used unknown",
        ),
        (
            "Held back by",
            "other runs: they have the rest of the threads",
        ),
        (
            "More busy  ",
            "than allowed, because its tests can start programs",
        ),
    ] {
        let line = super::told(&told, name);
        assert!(line.contains(said), "{said}\n{told}");
    }
}

/// The whole target takes minutes, and what a filter names takes seconds. So a narrowed run says
/// that its time is not known, and is held against none of the full runs.
#[test]
fn a_run_with_a_filter_is_held_against_the_runs_with_the_same_filter() {
    let filter = "--filter lane";
    let narrowed = |usual: Option<u64>| {
        let mut doc = with(|q| {
            q.running.truncate(1);
            q.waiting.clear();
            let run = &mut q.running[0];
            (run.filter, run.usual_ms) = (Some(filter.into()), usual);
        });
        if usual.is_some()
            && let fastgate_status::Part::Read(c) = &mut doc.commands
        {
            let mut like: Vec<_> = c.runs.iter_mut().collect();
            like.retain(|r| r.targets.iter().any(|t| t.target == "api"));
            assert!(like.len() > 2, "the story has more runs of api");
            like.truncate(2);
            like.into_iter()
                .for_each(|r| r.filter = Some(filter.into()));
        }
        let mut stage = Stage::new(doc);
        stage.styled(120, 40);
        stage.press("up up up");
        stage.screens(120, 40)
    };
    let unknown = narrowed(None);
    assert!(line(&unknown, "api  ").contains("no usual time yet"));
    let asked = super::told(&unknown, "Asked for  ");
    assert!(
        asked.contains("--filter lane, whose usual time is not known yet"),
        "{unknown}"
    );
    assert!(!unknown.contains("Last runs"), "{unknown}");
    let known = narrowed(Some(150_000));
    assert!(line(&known, "api  ").contains("of ~2m 30s"), "{known}");
    assert!(
        known.contains("Last runs of api with its filter"),
        "{known}"
    );
}

#[test]
fn the_wait_in_line_is_no_part_of_how_a_run_compares() {
    let mut doc = super::idle();
    if let fastgate_status::Part::Read(c) = &mut doc.commands {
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
    let said = super::told(&screen, "Time  ");
    assert!(said.contains("1m 30s  waited 1m 00s of that"), "{said}");
    assert!(said.contains("the rest is as long as usual"), "{said}");
}

#[test]
fn memory_holders_in_the_waiting_detail() {
    let doc = with(|q| {
        let w = &mut q.waiting[0];
        w.memory_detail=Some(serde_json::from_value(serde_json::json!({
            "minimum":12u64<<30,"preferred":12u64<<30,"minimum_runner":12u64<<30,
            "preferred_runner":12u64<<30,"services":0,"reusable":0,
            "available": 24u64<<30, "floor": 1536u64<<20,
            "budget":true,"limit":"fixed request","per_thread":null,
            "holders":q.running.iter().map(|r|serde_json::json!({
                "kind":"run","name":r.target,"promised":r.memory,"used":r.memory_now,
                "counted":r.memory,"reusable":0,"left_ms":r.usual_ms.and_then(|n|n.checked_sub(r.running_ms))
            })).collect::<Vec<_>>()
        })).unwrap());
    });
    let screen = Stage::new(doc).screen(160, 48);
    assert!(
        screen.contains("It is 3.9 GiB short.") && screen.contains("11.2 GiB in use"),
        "{screen}"
    );
    crate::testing::committed("memory-holders", &[("Budget wait".into(), screen)]);
}
