use super::{failed, grown, held, never_started, reused, run, secs, target, unmeasured};
use crate::{Bytes, Cost, Filter, Read, Time, middle, stages, story, summary};
use fastgate_analytics::commands::{Command, Reused};
use serde_json::json;
use std::time::Duration;

#[test]
fn an_empty_phase_record_says_nothing_unless_the_check_took_no_time() {
    use crate::numbers::phase;
    let mut check = target("api", 0, 80);
    check.phases.as_mut().unwrap().build = None;
    assert_eq!(phase(&check, |p| p.build), Some(Duration::ZERO));
    assert_eq!(phase(&check, |p| p.test), Some(secs(60)));
    check.phases.as_mut().unwrap().test = None;
    assert_eq!(phase(&check, |p| p.build), None);
    assert_eq!(phase(&check, |p| p.test), None);
    check.wall = Duration::ZERO;
    assert_eq!(phase(&check, |p| p.test), Some(Duration::ZERO));
}

#[test]
fn a_sum_says_how_many_of_its_parts_are_unknown_and_none_is_no_zero() {
    let some = Time::of([Some(secs(1)), None, Some(secs(2))]);
    assert_eq!(some.total(), Some(secs(3)));
    assert_eq!(some.whole(), None);
    assert_eq!(
        json!(some),
        json!({"ms": 3000, "recorded": 2, "unknown": 1})
    );
    let none = Time::of([None]);
    assert_eq!(none.total(), None);
    let told = json!({"ms": null, "recorded": 0, "unknown": 1});
    assert_eq!(json!(none), told);
    assert_eq!(Time::default().whole(), Some(Duration::ZERO));
    let bytes = Bytes::of([Some(5), Some(7)]);
    let told = json!({"bytes": 12, "recorded": 2, "unknown": 0});
    assert_eq!(json!(bytes), told);
}

#[test]
fn a_sum_of_less_than_half_of_its_parts_is_not_told_as_one() {
    let sum = |known: usize, unknown: usize| {
        let parts = std::iter::repeat_n(Some(1), known);
        Bytes::of(parts.chain(std::iter::repeat_n(None, unknown)))
    };
    assert_eq!(sum(2, 2).mostly(), Some(2));
    assert_eq!((sum(2, 3).mostly(), sum(2, 3).total()), (None, Some(2)));
    assert_eq!(sum(0, 0).mostly(), Some(0));
}

#[test]
fn the_stages_add_up_to_the_whole_time_and_a_run_that_did_not_say_has_its_own() {
    let told = run("a", 0);
    let untold = unmeasured(run("b", 1));
    let found = stages([&told, &untold]);
    let sum: Duration = found.iter().filter_map(|stage| stage.time.total()).sum();
    assert_eq!(sum, secs(200));
    let names: Vec<&str> = found.iter().map(|stage| stage.stage).collect();
    assert_eq!(
        names,
        ["waited", "ready", "built", "tested", "finished", "unknown"]
    );
    let shares: f64 = found.iter().filter_map(|stage| stage.share).sum();
    assert!((shares - 1.0).abs() < 1e-9, "{shares}");
    assert_eq!(found[0].time.unknown(), 1);

    assert_eq!(stages([&told]).len(), 5, "nothing is unknown");
    for stage in &stages([&untold])[..5] {
        assert_eq!((stage.time.total(), stage.share), (None, None), "{stage:?}");
    }
}

#[test]
fn the_threads_used_leave_out_the_wait_and_every_run_that_lacks_a_number() {
    // Two threads for 80 s, of four for the 90 s after the wait.
    let cost = Cost::of([&run("a", 0)]);
    assert_eq!(cost.core.whole(), Some(secs(160)));
    assert_eq!(cost.held.whole(), Some(secs(360)));
    let used = cost.utilisation.expect("both are known");
    assert!((used - 160.0 / 360.0).abs() < 1e-9, "{used}");

    let mut half = run("b", 1);
    half.widths = None;
    let mut partly = run("d", 3);
    partly.targets = vec![target("api", 15, 35), target("web", 15, 95)];
    partly.targets[1].cpu = Err("not measured".into());
    let all = Cost::of([&run("a", 0), &half, &unmeasured(run("c", 2)), &partly]);
    assert_eq!(all.utilisation, cost.utilisation);
    assert_eq!((all.core.unknown(), all.held.unknown()), (2, 2));
    assert_eq!(all.wall.whole(), Some(secs(400)));
    assert_eq!(Cost::of([&unmeasured(run("c", 2))]).utilisation, None);
}

/// Against the threads at the start, the last of these runs used 117 % of its threads.
#[test]
fn the_threads_used_are_a_share_of_those_the_run_had_at_each_moment() {
    let of = |threads: &[(u64, u32)], core: u64| {
        let mut run = run("a", 0);
        run.widths = Some(held(threads));
        run.targets[0].cpu.as_mut().expect("measured").cpu = secs(core);
        let cost = Cost::of([&run]);
        (cost.held.whole(), cost.utilisation)
    };
    // 4 for 90 s, as 4 threads at the start times the time past the line.
    assert_eq!(of(&[(10, 4)], 90), (Some(secs(360)), Some(0.25)));
    // 12 for 30 s and 4 for 60 s.
    let shrinks = of(&[(10, 12), (40, 4)], 150);
    assert_eq!(shrinks, (Some(secs(600)), Some(0.25)));
    // 4 for 30 s and 12 for 60 s.
    let grows = of(&[(10, 4), (40, 12)], 420);
    assert_eq!(grows, (Some(secs(840)), Some(0.5)));
}

/// An older fastgate kept the threads at the start only, and a run inside another run has those of
/// that one, which already count there.
#[test]
fn a_run_that_does_not_say_how_its_threads_changed_has_no_share() {
    let mut untold = run("b", 1);
    untold.widths = None;
    let mut cut = grown("c", 2);
    cut.widths.as_mut().expect("its widths").left_out = 1;
    for run in [&untold, &cut] {
        let cost = Cost::of([run]);
        assert_eq!((cost.held.total(), cost.utilisation), (None, None));
        assert_eq!(cost.core.whole(), Some(secs(160)), "that is known");
        assert_eq!(Read::of(&[run]).lacking.threads, 1);
    }
    let with_outer = Cost::of([&grown("a", 0), &untold]);
    assert_eq!(with_outer.held.total(), Some(secs(840)), "counted once");
    assert_eq!(
        with_outer.utilisation,
        Cost::of([&grown("a", 0)]).utilisation
    );
}

#[test]
fn a_target_that_never_started_used_nothing_and_lacks_nothing() {
    let mut stopped = run("a", 0);
    stopped.targets.push(never_started("web"));
    assert_eq!(Cost::of([&stopped]).core.whole(), Some(secs(160)));
    let read = Read::of(&[&stopped]);
    assert_eq!(read.lacking.core, 0);
}

#[test]
fn what_was_read_counts_the_runs_that_lack_a_number() {
    let (whole, mut lacking) = (run("a", 3), unmeasured(run("b", 5)));
    lacking.targets.push(lacking.targets[0].clone());
    let mut other = run("c", 4);
    other.project = "bakery".into();
    // It ran nothing, so it asked for no threads.
    other.targets.clear();
    (other.grant_threads, other.widths) = (None, None);
    let read = Read::of(&[&whole, &lacking, &other]);
    assert_eq!(
        (read.runs, read.first_ms, read.last_ms),
        (3, Some(180_000), Some(300_000))
    );
    let projects: Vec<(&str, usize)> = (read.projects.iter())
        .map(|p| (p.project.as_str(), p.runs))
        .collect();
    assert_eq!(projects, [(super::SHOP, 2), ("bakery", 1)]);
    let lacks = read.lacking;
    assert_eq!((lacks.stages, lacks.core, lacks.threads), (1, 1, 1));
    // One run, and as many targets as the sum of the core time leaves out.
    let cost = Cost::of([&whole, &lacking, &other]);
    assert_eq!((lacks.core_targets, cost.core.unknown()), (2, 2));
}

#[test]
fn a_targets_row_adds_up_its_runs_and_keeps_each_project_apart() {
    let mut second = failed(run("b", 1), "login", "boom");
    second.targets = vec![target("api", 0, 30), target("web", 0, 95)];
    second.targets[0].status = "failed".into();
    let mut third = run("c", 2);
    third.targets.clear();
    third.reused = vec![reused("api", "a")];
    let mut other = run("d", 3);
    other.project = "bakery".into();
    let runs = [run("a", 0), second, third, other];
    let runs: Vec<&Command> = runs.iter().collect();

    let all = summary(&runs, &Filter::default(), 10);
    let rows: Vec<_> = (all.targets.iter())
        .map(|t| {
            (
                t.project.as_str(),
                t.target.as_str(),
                t.ran,
                t.reused,
                t.failed,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (super::SHOP, "api", 2, 1, 1),
            (super::SHOP, "web", 1, 0, 0),
            ("bakery", "api", 1, 0, 0),
        ]
    );
    assert_eq!(all.targets[0].time.whole(), Some(secs(110)));
    assert_eq!(all.targets[0].core.whole(), Some(secs(220)));
    assert_eq!(all.targets[0].waited.whole(), Some(Duration::ZERO));

    // One run was red, and it is in the sums and not in what one run takes.
    let whole = &all.targets[0].whole;
    assert_eq!(
        (whole.runs, whole.sides.time_ms.middle),
        (1, Some(80_000.0))
    );

    let asked = Filter {
        target: Some("web".into()),
        ..Filter::default()
    };
    let web = summary(&runs, &asked, 10);
    assert_eq!((web.targets.len(), web.targets_in_all), (1, 1));
    let one = summary(&runs, &Filter::default(), 1);
    assert_eq!(
        (one.targets.len(), one.targets_in_all, one.longest.len()),
        (1, 3, 1)
    );
}

#[test]
fn the_waits_stand_by_their_reason_and_the_results_by_their_number() {
    let waited = |id: &str, kind: Option<&str>, secs_in_line: u64| {
        let mut run = run(id, 0);
        run.wait_kind = kind.map(str::to_owned);
        run.parts.as_mut().expect("it says").waited = secs(secs_in_line);
        run
    };
    let runs = [
        waited("a", Some("threads"), 10),
        waited("b", Some("floor"), 50),
        waited("c", Some("threads"), 10),
        waited("d", None, 5),
        waited("e", None, 0),
        failed(waited("f", None, 0), "login", "boom"),
    ];
    let runs: Vec<&Command> = runs.iter().collect();
    let found = summary(&runs, &Filter::default(), 10);
    let waits: Vec<_> = (found.waits.iter())
        .map(|w| (w.kind.as_deref(), w.runs, w.time.whole()))
        .collect();
    assert_eq!(
        waits,
        [
            (Some("floor"), 1, Some(secs(50))),
            (Some("threads"), 2, Some(secs(20))),
            (None, 1, Some(secs(5))),
        ],
        "a run that did not wait is no row"
    );
    let results: Vec<_> = found.results.iter().map(|r| (r.result, r.runs)).collect();
    assert_eq!(results, [("passed", 5), ("failed", 1)]);
}

#[test]
fn the_middle_needs_three_values() {
    assert_eq!(middle(vec![secs(1), secs(2)]), None);
    assert_eq!(middle(vec![secs(9), secs(1), secs(2)]), Some(secs(2)));
}

/// One run built in RAM, one on the SSD, and one reused the pass of the first.
#[test]
fn bytes_to_ram_and_to_the_ssd_are_told_apart_for_one_run_and_for_many() {
    let wrote = |id: &str, minute, ssd: u64, ram: u64| {
        let mut run = run(id, minute);
        run.targets[0].writes = Ok((ssd, "cgroup".into()));
        run.targets[0].ram_bytes = Some(ram);
        run
    };
    let mut answered = run("c", 3);
    answered.targets = vec![never_started("web")];
    answered.reused = vec![Reused {
        saved_bytes: Some(20),
        ..reused("api", "a")
    }];
    let runs = [wrote("a", 1, 10, 50), wrote("b", 2, 40, 0), answered];
    let one = story(&runs[0], &runs, &runs).written.told();
    let split = (one.written_bytes, one.ssd_bytes, one.ram_bytes);
    assert_eq!(split, (Some(60), Some(10), Some(50)));
    let all: Vec<&Command> = runs.iter().collect();
    let all = json!(summary(&all, &Filter::default(), 5).written);
    let told = json!({
        "written_bytes": 100, "ssd_bytes": 50, "ram_bytes": 50, "reused_bytes": 20,
        "off_ssd_bytes": 70, "cached": 0.583, "unknown": {"ssd": 0, "ram": 0, "reused": 0},
    });
    assert_eq!(all, told);
}
