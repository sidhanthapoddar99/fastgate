use super::*;

const PANIC: &str = "\nrunning 1 test\ntest tests::fails ... FAILED\n\nthread 'tests::fails' (12) panicked at src/lib.rs:5:26:\nassertion `left == right` failed: one is not two\n  left: 1\n right: 2\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n";

#[test]
fn a_panic_gives_its_place_and_message() {
    let (at, cause, cut) = cause(PANIC, Some(Why::Failed));
    assert!(!cut);
    assert_eq!(at.as_deref(), Some("src/lib.rs:5:26"));
    assert_eq!(
        cause,
        [
            "assertion `left == right` failed: one is not two",
            "  left: 1",
            " right: 2"
        ]
    );
}

#[test]
fn the_text_is_capped() {
    let f = Failure {
        target: "t".into(),
        case: "b x".into(),
        status: CaseStatus::Failed,
        why: Some(Why::Failed),
        duration_ms: Some(10.0),
        retries: None,
        location: Some("a.rs:1:1".into()),
        cause: vec!["boom".into()],
        cause_cut: false,
        same_cause: vec!["b y".into()],
        same_cause_count: 1,
        rerun: "fastgate run t --case 'b x'".into(),
        log: "/l".into(),
    };
    let (all, cut) = text(std::slice::from_ref(&f), 30);
    assert!(!cut);
    assert_eq!(all.lines().count(), 5, "{all}");
    let (short, cut) = text(&[f.clone(), f], 6);
    assert!(cut);
    assert_eq!(
        short.lines().count(),
        6,
        "the second failure is left out whole, and a line says so"
    );
    assert!(
        short.contains("rerun: fastgate run t --case 'b x'\n"),
        "{short}"
    );
    assert!(short.ends_with("holds the first\n"), "{short}");
}

#[test]
fn a_huge_assertion_is_cut_and_marked() {
    let huge = format!(
        "thread 'x' panicked at a.rs:1:1:\n{}\n",
        "y".repeat(1_000_000)
    );
    let (_, cause, cut) = cause(&huge, Some(Why::Failed));
    assert!(cut);
    assert!(
        cause[0].chars().count() <= LINE_CHARS + 1,
        "{}",
        cause[0].len()
    );
    let many: String = (0..20).map(|i| format!("line {i}\n")).collect();
    assert!(
        cause_of(&many).2,
        "lines past the sixth are marked as left out"
    );
}

fn cause_of(text: &str) -> (Option<String>, Vec<String>, bool) {
    cause(text, Some(Why::Failed))
}

fn sample() -> Failure {
    Failure {
        target: "t".into(),
        case: "b x".into(),
        status: CaseStatus::Failed,
        why: Some(Why::Failed),
        duration_ms: Some(10.0),
        retries: None,
        location: Some("a.rs:1:1".into()),
        cause: vec!["boom".into()],
        cause_cut: false,
        same_cause: Vec::new(),
        same_cause_count: 0,
        rerun: "fastgate run t --case 'b x'".into(),
        log: "/l".into(),
    }
}

#[test]
fn even_the_first_failure_never_passes_the_line_limit() {
    let (short, cut) = text(&[sample()], 2);
    assert!(cut, "{short}");
    assert!(short.lines().count() <= 2, "{short}");
    assert!(
        short.contains("not shown"),
        "the omission is marked: {short}"
    );
}

#[test]
fn a_huge_panic_location_is_cut_and_marked() {
    let place = format!("{}.rs:1:1", "d/".repeat(100_000));
    let (location, _, cut) = cause(
        &format!("thread 'x' panicked at {place}:\nboom\n"),
        Some(Why::Failed),
    );
    let location = location.expect("a place");
    assert!(
        location.chars().count() <= LINE_CHARS + 1,
        "{}",
        location.len()
    );
    assert!(cut, "the cut is marked");
}

fn failed_target(case: &str) -> TargetReport {
    let result = fastgate_run::case::CaseResult::new(
        CaseId(case.into()),
        fastgate_run::case::Reported::Failed,
        None,
    );
    let c = Judged {
        case_key: None,
        result,
        status: CaseStatus::Failed,
        why: Some(Why::Failed),
    };
    TargetReport {
        name: "all".into(),
        status: fastgate_run::verdict::TargetStatus::Failed,
        cases: vec![c],
        skipped: 0,
        diagnostics: Vec::new(),
        filter_missed: false,
        tool: None,
        filterable: true,
        wall: std::time::Duration::ZERO,
        peak_bytes: None,
        build_placement: fastgate_run::builds::Placement::Disk("test fixture".into()),
        build_seed: Vec::new(),
        writes: Err("no workload started"),
        peak_scope: "none",
        busy: None,
        log: "/l".into(),
        parts: Vec::new(),
    }
}

#[test]
fn a_case_whose_shown_id_is_masked_reruns_its_whole_target() {
    let t = failed_target(&format!("foo {}", fastgate_workspace::config::secret::MASK));
    let f = failure(&t, &t.cases[0], "fastgate run");
    assert_eq!(f.rerun, "fastgate run all", "{}", f.rerun);
}

#[test]
fn native_doctest_reruns_run_the_target_without_an_exact_case() {
    let t = failed_target("rustdoc/sample src/lib.rs - demo (line 2)");
    let run = "fastgate run --config project.toml";
    let expected = "fastgate run --config project.toml --no-fail-fast all";
    let f = failure(&t, &t.cases[0], run);
    assert_eq!(f.rerun, expected);

    let event = fastgate_run::driver::CaseEvent {
        target: "all",
        part: Some("docs"),
        result: &t.cases[0].result,
        filterable: true,
        log: &t.log,
    };
    assert_eq!(observed(&event, run).unwrap().rerun, expected);

    let mut part = failed_target("docs::rustdoc/sample src/lib.rs - demo (line 2)");
    part.parts.push(fastgate_run::session::PartReport::Result {
        name: "docs".into(),
        status: part.status,
        tool: Some("fastgate rust".into()),
        log: part.log.clone(),
        wall: std::time::Duration::ZERO,
        filterable: true,
        skipped: 0,
        reason: None,
    });
    let f = failure(&part, &part.cases[0], run);
    assert_eq!(f.rerun, expected);

    let t = failed_target("sample regular_test");
    let f = failure(&t, &t.cases[0], run);
    assert_eq!(f.rerun, format!("{expected} --case 'sample regular_test'"));
}

#[test]
fn a_line_break_inside_an_id_counts_against_the_limit() {
    let mut odd = sample();
    odd.case = "b\nx\ny".into();
    odd.rerun = "fastgate run t --case 'b\nx\ny'".into();
    odd.log = "/l\nog".into();
    let all = [odd.clone(), odd.clone(), odd];
    let (shown, truncated) = text(&all, 1);
    assert!(
        truncated && shown.contains("3 failure(s) not shown") && shown.contains(r"/l\nog"),
        "{shown}"
    );
    for max in 0..20 {
        let (shown, _) = text(&all, max);
        assert!(
            shown.lines().count() <= max,
            "{max}: {} lines\n{shown}",
            shown.lines().count()
        );
    }
}
