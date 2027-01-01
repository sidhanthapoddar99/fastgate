use super::*;

fn day(age: u32, project: &str, runs: u64) -> TargetDay {
    TargetDay {
        age,
        day: String::new(),
        project: project.into(),
        kind: "test".into(),
        target: "api".into(),
        worktree: "/w".into(),
        narrowed: false,
        runs,
        failed: 0,
        wall_ms: runs * 1_000,
        reused: 0,
        saved_ms: 0,
        saved_unknown: 0,
        write_bytes: runs * 10,
        write_unknown: 0,
        ram_bytes: 0,
        ram_unknown: 0,
        saved_bytes: 0,
        saved_bytes_unknown: 0,
        cpu_ms: runs * 8_000,
        cpu_unknown: 0,
        cpu_wall_ms: None,
        build_ms: 0,
        test_ms: 0,
        phases_unknown: 0,
        phases_wall_ms: None,
        first_commit: None,
        full: Spread::default(),
    }
}

#[test]
fn a_range_and_the_one_before_it_never_share_a_day() {
    for range in [Range::Today, Range::Week, Range::Month] {
        let (now, before) = (range.window(), range.before());
        assert_eq!(before.from, now.to + 1);
        assert_eq!(before.to - before.from, now.to - now.from, "{range:?}");
    }
}

#[test]
fn days_before_the_first_kept_run_are_not_counted() {
    let doc = crate::testing::story();
    let time = Time::of(&doc);
    let fastgate_status::Part::Read(c) = &doc.commands else {
        panic!("the story has its commands");
    };
    let now = i64::try_from(doc.at_ms).expect("a time");
    let counted = |age: i64, range: Range| {
        let mut c = c.clone();
        c.oldest_ms = Some(now - age * crate::model::time::DAY_MS);
        all_counted(&c, &time, range.before())
    };
    assert!(counted(14, Range::Week) && counted(2, Range::Today));
    assert!(!counted(13, Range::Week), "its first day may miss runs");
    assert!(!counted(9, Range::Week) && !counted(0, Range::Today));
}

#[test]
fn one_pass_gives_every_project_its_own_total() {
    let rows = [day(0, "a", 2), day(6, "b", 3), day(3, "a", 4)];
    let by = grouped(rows.iter(), |d| d.project.as_str());
    assert_eq!(by["a"].runs, 6);
    assert_eq!(by["b"].written.known, 30);
    assert_eq!(total(rows.iter()).runs, 9);
}

#[test]
fn a_run_without_a_measure_makes_the_total_a_floor() {
    let mut short = day(0, "a", 4);
    short.write_unknown = 1;
    let t = total([short, day(1, "a", 2)].iter());
    assert_eq!(t.written.show(|n| n.to_string()), "60+");
    assert_eq!((t.written.missing, t.written.of), (1, 6));
}

#[test]
fn threads_are_exact_only_against_the_time_they_were_measured_in() {
    let mut d = day(0, "a", 4);
    assert_eq!(
        target_threads(&total([d.clone()].iter())),
        Ratio::Exact(8.0)
    );
    (d.cpu_unknown, d.cpu_ms) = (2, 16_000);
    assert_eq!(
        target_threads(&total([d.clone()].iter())),
        Ratio::AtLeast(4.0),
        "two of four runs were not measured"
    );
    d.cpu_wall_ms = Some(2_000);
    assert_eq!(target_threads(&total([d].iter())), Ratio::Exact(8.0));
}

#[test]
fn targets_side_by_side_divide_by_the_runs_own_time() {
    let t = total([day(0, "a", 2), day(0, "b", 2)].iter());
    let parts = CommandParts {
        built_ms: 1_500,
        tested_ms: 500,
        ..CommandParts::default()
    };
    assert_eq!(threads_busy(&t, &parts, 0), Ratio::Exact(16.0));
    assert_eq!(threads_busy(&t, &parts, 1), Ratio::AtMost(16.0));
    let mut short = day(0, "a", 2);
    short.cpu_unknown = 1;
    assert_eq!(
        threads_busy(&total([short].iter()), &parts, 1),
        Ratio::Unknown,
        "both miss a run, and it may not be the same one"
    );
    assert_eq!(
        threads_busy(&t, &CommandParts::default(), 0),
        Ratio::Unknown
    );
}

#[test]
fn a_run_that_did_not_split_its_time_changes_no_share_of_the_others() {
    let mut d = day(0, "a", 10);
    (d.build_ms, d.test_ms) = (3_000, 6_000);
    let all = Split::of(&total([d.clone()].iter())).expect("measured");
    assert_eq!((all.built, all.tested, all.other), (3_000, 6_000, 1_000));
    // One more run of ten seconds was stopped.
    (d.runs, d.wall_ms, d.phases_unknown) = (11, 20_000, 1);
    d.phases_wall_ms = Some(10_000);
    assert_eq!(Split::of(&total([d.clone()].iter())), Some(all));
    // Without the time of the others, what was neither cannot be told from the stopped run.
    d.phases_wall_ms = None;
    assert_eq!(Split::of(&total([d].iter())), None);
}
