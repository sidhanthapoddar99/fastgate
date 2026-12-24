use super::*;

fn case(name: &str, ms: u64) -> Case {
    Case {
        name: name.into(),
        program: None,
        timings_ms: vec![ms],
        log_bytes: Vec::new(),
    }
}

fn rust_case(program: &str, name: &str, ms: u64) -> Case {
    Case {
        program: Some(program.into()),
        ..case(&format!("{program} {name}"), ms)
    }
}

fn target(cases: Vec<Case>) -> Target {
    Target {
        name: "suite".into(),
        kind: UnitKind::Test,
        wall_ms: Vec::new(),
        own: Own::default(),
        width: Some(2),
        cases,
        case_runs: 1,
        log_bytes: Vec::new(),
        memory: None,
        database: None,
        runs: Vec::new(),
        red: false,
        record: None,
        settings: None,
    }
}

fn only(input: &Input, code: &str) -> Vec<Insight> {
    detect(input)
        .into_iter()
        .filter(|finding| finding.code == code)
        .collect()
}

const ALPINE: &str = "PostgreSQL 18.7 on x86_64-pc-linux-musl, compiled by gcc (Alpine 15.2.0)";
const DEBIAN: &str = "PostgreSQL 18.7 on x86_64-pc-linux-gnu, compiled by gcc (Debian 14.2.0-19)";

fn on_server(version: &str, runs_ms: &[u64]) -> Input {
    let database = crate::insights::Database {
        target: "suite".into(),
        image: "registry.example/our-postgres:18".into(),
        version: version.into(),
    };
    Input {
        targets: vec![Target {
            own: Own::exact(runs_ms),
            database: Some(database),
            ..target(Vec::new())
        }],
        ..Input::default()
    }
}

#[test]
fn a_server_built_for_alpine_is_known_by_its_own_words_and_not_by_its_images_name() {
    let found = only(&on_server(ALPINE, &[38_000, 40_000, 44_000]), SERVER);
    let [one] = &found[..] else {
        panic!("{found:?}")
    };
    // What a run without other work beside its queries won, and no target wins more.
    assert_eq!(most_wins(one), Some(Duration::from_secs(10).into()));
    assert_eq!(wins(&one.code, None), Some(Wins::AtMost));
    for told in [
        "registry.example/our-postgres:18",
        "sorts text in another order",
        r#"`initdb-args = ["--locale=C.UTF-8"]`"#,
    ] {
        assert!(one.message.contains(told), "{}", one.message);
    }

    assert!(only(&on_server(DEBIAN, &[40_000]), SERVER).is_empty());
    // Half a second in a run is not worth another image.
    assert!(only(&on_server(ALPINE, &[1_900]), SERVER).is_empty());
    assert!(only(&on_server(ALPINE, &[]), SERVER).is_empty());
}

#[test]
fn a_pole_must_exceed_the_shared_work_floor_at_the_observed_width() {
    let mut suite = target(vec![
        case("slow", 5_000),
        case("b", 4_250),
        case("c", 4_250),
    ]);
    suite.wall_ms = vec![10_000];
    let mut input = Input {
        targets: vec![suite],
        ..Input::default()
    };
    let findings = only(&input, LONG_POLE);
    assert_eq!(findings[0].subject.as_deref(), Some("slow"));
    assert_eq!(findings[0].evidence["peer_floor_ms"], 4_250);
    assert_eq!(findings[0].evidence["program_scope"], 0);
    let split = most_wins(&findings[0]).expect("a time");
    let took = findings[0].evidence["median_ms"];
    assert_eq!(split, Duration::from_millis(took - 4_250).into());

    input.targets[0].width = Some(1);
    assert!(only(&input, LONG_POLE).is_empty());
    input.targets[0].width = None;
    assert!(only(&input, LONG_POLE).is_empty());
    input.targets[0].width = Some(2);
    input.targets[0].cases[1].timings_ms[0] += 1;
    assert!(only(&input, LONG_POLE).is_empty());
    input.targets[0].cases[1].timings_ms[0] -= 1;
    input.targets[0].cases[0].timings_ms[0] -= 1;
    assert!(only(&input, LONG_POLE).is_empty());
}

#[test]
fn a_small_case_cannot_bound_a_much_longer_measured_target() {
    let mut suite = target(vec![case("interesting", 5_000), case("peer", 100)]);
    suite.wall_ms = vec![60_000];
    let mut input = Input {
        targets: vec![suite],
        ..Input::default()
    };
    assert!(only(&input, LONG_POLE).is_empty());
    input.targets[0].wall_ms = vec![10_000];
    let proven = only(&input, LONG_POLE);
    assert_eq!(proven[0].evidence["target_median_wall_ms"], 10_000);
    assert_eq!(proven[0].evidence["wall_share_bp"], 5_000);
    input.targets[0].wall_ms.clear();
    assert!(only(&input, LONG_POLE).is_empty());
}

#[test]
fn only_an_identified_rust_executable_can_supply_a_program_pole() {
    let mut cases = vec![
        rust_case("db::integration", "live_concurrent::runs", 24_000),
        rust_case("db::integration", "live_concurrent::peer", 14_000),
    ];
    cases.extend(
        (0..14).map(|number| rust_case("other::integration", &format!("test_{number}"), 10_000)),
    );
    let mut input = Input {
        targets: vec![target(cases)],
        ..Input::default()
    };
    let findings = only(&input, LONG_POLE);
    assert_eq!(findings[0].evidence["program_scope"], 1);
    assert_eq!(
        findings[0].subject.as_deref(),
        Some("db::integration live_concurrent::runs")
    );
    assert!(
        findings[0]
            .message
            .contains("estimated minimum for the executable db::integration")
    );
    for case in &mut input.targets[0].cases {
        case.program = None;
    }
    assert!(only(&input, LONG_POLE).is_empty());
}

#[test]
fn the_top_two_percent_must_account_for_thirty_percent_of_case_time() {
    let mut cases = vec![case("slowest", 1_500), case("next", 1_500)];
    cases.extend((0..98).map(|i| case(&format!("case_{i}"), if i < 70 { 100 } else { 0 })));
    let mut input = Input {
        targets: vec![target(cases)],
        ..Input::default()
    };
    let findings = only(&input, LONG_TAIL);
    assert_eq!(findings[0].evidence["tail_cases"], 2);
    assert!(
        findings[0]
            .message
            .starts_with("Review the 2 slowest cases")
    );
    assert_eq!(findings[0].evidence["share_bp"], 3_000);
    input.targets[0].cases[0].timings_ms[0] -= 1;
    assert!(only(&input, LONG_TAIL).is_empty());
    input.targets[0].cases = vec![
        case("slow", 1_800),
        case("b", 900),
        case("c", 900),
        case("d", 900),
    ];
    let one = only(&input, LONG_TAIL);
    assert_eq!(one[0].evidence["tail_cases"], 1);
    assert!(one[0].message.starts_with("Review the slowest case in"));
}

#[test]
fn concentration_shows_a_multi_case_module_at_the_share_and_time_boundaries() {
    let mut input = Input {
        targets: vec![target(vec![
            rust_case("app::integration", "analysis::gate::first", 1_000),
            rust_case("app::integration", "analysis::gate::nested::second", 1_000),
            case("other", 18_000),
        ])],
        ..Input::default()
    };
    let findings = only(&input, CONCENTRATION);
    assert_eq!(findings.len(), 2);
    assert_eq!(
        findings[0].subject.as_deref(),
        Some("app::integration analysis::gate")
    );
    assert_eq!(findings[0].evidence["share_bp"], 1_000);
    assert_eq!(findings[1].subject.as_deref(), Some("integration programs"));
    input.targets[0].cases[2].timings_ms[0] += 1;
    assert!(only(&input, CONCENTRATION).is_empty());
    input.targets[0].cases[2].timings_ms[0] = 10_000;
    input.targets[0].cases[0].timings_ms[0] -= 1;
    assert!(only(&input, CONCENTRATION).is_empty());
}

#[test]
fn concentration_counts_named_integration_executables_and_excludes_unit_programs() {
    let input = Input {
        targets: vec![target(vec![
            rust_case("app::integration", "general::case", 1_000),
            rust_case("app::extra", "general::case", 2_000),
            rust_case("app::bin/command", "general::case", 1_000),
            rust_case("app::doctest", "general::case", 1_000),
            rust_case("app", "general::case", 1_000),
        ])],
        ..Input::default()
    };
    let findings = only(&input, CONCENTRATION);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].evidence["group_case_ms"], 3_000);
    assert_eq!(findings[0].evidence["share_bp"], 5_000);
}

#[test]
fn imbalance_compares_one_gate_and_requires_shorter_peers() {
    let mut input = Input {
        gates: vec![Gate {
            wall_ms: 10_000,
            targets: vec![("leading".into(), 7_000), ("peer".into(), 4_200)],
        }],
        ..Input::default()
    };
    let findings = only(&input, IMBALANCE);
    assert_eq!(findings[0].target, "leading");
    assert_eq!(findings[0].evidence["share_bp"], 7_000);
    input.gates[0].targets[1].1 += 1;
    assert!(only(&input, IMBALANCE).is_empty());
    input.gates[0].targets[1].1 = 0;
    input.gates[0].wall_ms = 6_999;
    assert!(only(&input, IMBALANCE).is_empty());
    input.gates[0].targets.pop();
    assert!(only(&input, IMBALANCE).is_empty());
}

#[test]
fn trend_compares_two_medians_and_checks_both_growth_floors() {
    let mut target = target(vec![case("changed", 0)]);
    target.kind = UnitKind::Lint;
    target.own = Own::exact(&[2_500, 2_500, 2_450, 2_000, 2_000, 1_950]);
    target.cases[0].timings_ms = vec![1_025, 1_025, 1_025, 800, 800, 800];
    let mut input = Input {
        targets: vec![target],
        ..Input::default()
    };
    let findings = only(&input, TREND);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, UnitKind::Lint);
    assert_eq!(findings[0].evidence["growth_bp"], 2_500);
    assert_eq!(
        findings[0].next,
        ["fastgate", "status", "--machine", "--json"]
    );
    input.targets[0].own = Own::exact(&[2_499, 2_500, 2_450, 2_000, 2_000, 1_950]);
    assert!(only(&input, TREND).is_empty());
    input.targets[0].own = Own::exact(&[99_000, 2_000, 2_000, 2_000, 2_000, 2_000]);
    assert!(only(&input, TREND).is_empty());
}

/// Runs of a target, newest first, each with its time and what it waited for others and for the
/// database broker.
fn ran(runs: &[(u64, Option<u64>, u64)]) -> Input {
    let ms = Duration::from_millis;
    let runs = runs.iter().map(|(wall, others, broker)| {
        let waits = Waits {
            others: others.map(ms),
            broker: Some(ms(*broker)),
        };
        (*wall, waits)
    });
    Input {
        targets: vec![Target {
            own: Own::of(runs),
            ..target(Vec::new())
        }],
        ..Input::default()
    }
}

#[test]
fn a_target_that_waited_longer_for_others_did_not_get_slower() {
    let quick = (4_000, Some(0), 0);
    let codes = |newest, older| {
        let runs = [[newest; 3], [older; 3]].concat();
        let found = detect(&ran(&runs)).into_iter();
        found.map(|finding| finding.code).collect::<Vec<_>>()
    };
    assert_eq!(codes((9_000, Some(0), 0), quick), [TREND, VARIANCE]);
    let input = ran(&[[(9_000, Some(500), 0); 3], [quick; 3]].concat());
    assert_eq!(only(&input, TREND)[0].evidence["recent_median_ms"], 8_500);
    for waited in [
        (9_000, Some(5_000), 0),
        (9_000, Some(0), 5_000),
        // Nobody recorded what it waited.
        (9_000, None, 0),
    ] {
        assert!(codes(waited, quick).is_empty(), "{waited:?}");
    }
    // The older runs can have waited too, and then they took even less for themselves.
    assert_eq!(codes((9_000, Some(0), 0), (4_000, None, 0)), [TREND]);
}

#[test]
fn variance_needs_a_spread_and_enough_samples() {
    let mut target = target(vec![case("variable", 0)]);
    target.cases[0].timings_ms = vec![1_000, 500, 500, 500, 500];
    let mut input = Input {
        targets: vec![target],
        ..Input::default()
    };
    let findings = only(&input, VARIANCE);
    assert_eq!(findings[0].subject.as_deref(), Some("variable"));
    assert_eq!(findings[0].evidence["p95_over_median_bp"], 20_000);
    input.targets[0].cases[0].timings_ms[0] -= 1;
    assert!(only(&input, VARIANCE).is_empty());
    input.targets[0].cases[0].timings_ms = vec![95_000, 500, 500, 500];
    assert!(only(&input, VARIANCE).is_empty());
}

#[test]
fn target_logs_surface_large_output_or_growth() {
    let mut suite = target(Vec::new());
    suite.log_bytes = vec![1_048_576];
    let mut input = Input {
        targets: vec![suite],
        ..Input::default()
    };
    let findings = only(&input, LOGS);
    assert_eq!(findings[0].evidence["output_bytes"], 1_048_576);
    input.targets[0].log_bytes[0] -= 1;
    assert!(only(&input, LOGS).is_empty());
    input.targets[0].log_bytes = vec![786_432, 524_288, 524_288, 524_288];
    let findings = only(&input, LOGS);
    assert_eq!(findings[0].evidence["growth_bytes"], 262_144);
    input.targets[0].log_bytes[0] -= 1;
    assert!(only(&input, LOGS).is_empty());
}

#[test]
fn captured_case_output_has_lower_thresholds_than_target_logs() {
    let mut suite = target(vec![case("noisy", 0)]);
    suite.cases[0].log_bytes = vec![64 * 1024];
    let mut input = Input {
        targets: vec![suite],
        ..Input::default()
    };
    let findings = only(&input, LOGS);
    assert_eq!(findings[0].evidence["output_bytes"], 64 * 1024);
    assert!(findings[0].message.contains("captured output"));
    input.targets[0].cases[0].log_bytes[0] -= 1;
    assert!(only(&input, LOGS).is_empty());
    input.targets[0].cases[0].log_bytes = vec![48 * 1024, 32 * 1024, 32 * 1024, 32 * 1024];
    let findings = only(&input, LOGS);
    assert_eq!(findings[0].evidence["growth_bytes"], 16 * 1024);
    input.targets[0].cases[0].log_bytes[0] -= 1;
    assert!(only(&input, LOGS).is_empty());
}

#[test]
fn memory_uses_an_exact_nonzero_grant_and_keeps_tmpfs_as_context() {
    let mut target = target(Vec::new());
    target.memory = Some(MemorySample {
        target: "unit".into(),
        kind: UnitKind::Test,
        peak_bytes: 850,
        grant_bytes: 1_000,
        tmpdir_peak_bytes: Some(100),
        tmpdir_limit_bytes: None,
        scratch_peak_bytes: None,
        scratch_limit_bytes: Some(400),
        shmem_peak_bytes: Some(200),
    });
    let mut input = Input {
        targets: vec![target],
        ..Input::default()
    };
    let findings = only(&input, MEMORY);
    assert_eq!(findings[0].evidence["share_bp"], 8_500);
    assert_eq!(findings[0].evidence["shmem_peak_bytes"], 200);
    assert!(!findings[0].evidence.contains_key("tmpdir_limit_bytes"));
    input.targets[0].memory.as_mut().unwrap().peak_bytes -= 1;
    assert!(only(&input, MEMORY).is_empty());
    input.targets[0].memory.as_mut().unwrap().grant_bytes = 0;
    assert!(only(&input, MEMORY).is_empty());
}

#[test]
fn a_large_target_whose_time_spreads_over_groups_is_split_by_them() {
    let ms = 30_000;
    let mut suite = target(vec![
        rust_case("app::integration", "execution::run::a", ms),
        rust_case("app::integration", "execution::run::b", ms),
        rust_case("app::integration", "runners::go::c", ms),
        rust_case("app::bin/app", "commands::d", ms),
        case("tests/test_x.py test_e", ms / 2),
    ]);
    suite.wall_ms = vec![90_000];
    let input = Input {
        targets: vec![suite],
        ..Input::default()
    };
    let found = only(&input, SPLIT);
    assert_eq!(found.len(), 1, "{found:?}");
    let split = &found[0];
    assert_eq!(split.evidence["groups"], 4);
    assert_eq!(split.evidence["largest_group_ms"], 60_000);
    assert!(
        split
            .message
            .starts_with("Split suite into smaller targets by its test groups.")
            && split
                .message
                .contains("app::integration execution 60.0s (44%)")
            && split.message.contains("tests/test_x.py 15.0s"),
        "{}",
        split.message
    );
}

#[test]
fn a_short_target_or_one_held_by_one_group_is_not_split() {
    let ms = 30_000;
    let cases = || {
        vec![
            rust_case("app::integration", "execution::a", ms * 3),
            rust_case("app::integration", "runners::b", ms),
        ]
    };
    let mut held = target(cases());
    held.wall_ms = vec![120_000];
    let mut short = target(vec![
        rust_case("app::integration", "execution::a", ms),
        rust_case("app::integration", "runners::b", ms),
    ]);
    short.wall_ms = vec![59_999];
    for suite in [held, short] {
        let input = Input {
            targets: vec![suite],
            ..Input::default()
        };
        assert!(only(&input, SPLIT).is_empty());
    }
}

#[test]
fn a_split_target_has_one_advice_that_keeps_the_numbers_of_the_others() {
    let ms = 30_000;
    let mut suite = target(vec![
        rust_case("app::integration", "execution::a", ms),
        rust_case("app::integration", "execution::b", ms),
        rust_case("app::integration", "runners::c", ms),
        rust_case("app::bin/app", "commands::d", ms),
    ]);
    suite.wall_ms = vec![100_000];
    let input = Input {
        targets: vec![suite],
        gates: vec![Gate {
            wall_ms: 110_000,
            targets: vec![("suite".into(), 100_000), ("other".into(), 5_000)],
        }],
    };
    let found = detect(&input);
    let codes: Vec<&str> = found.iter().map(|f| f.code.as_str()).collect();
    assert!(codes.contains(&SPLIT), "{codes:?}");
    assert!(
        !codes.contains(&IMBALANCE) && !codes.contains(&CONCENTRATION),
        "{codes:?}"
    );
    let split = found.iter().find(|f| f.code == SPLIT).expect("split");
    assert_eq!(split.evidence["gate_gate_ms"], 110_000);
    assert!(
        split.evidence.contains_key("group_group_cases"),
        "{:?}",
        split.evidence
    );
}
