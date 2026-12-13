use super::*;

fn gatherer() -> Gatherer {
    Gatherer::new(Setup {
        home: Err("no home in this test".into()),
        folder: PathBuf::from("/"),
        config: None,
        version: "0.0.0".into(),
        disk: Disk::Background,
        cases: false,
    })
}

#[test]
fn the_case_lists_say_why_they_were_not_read_until_a_view_wants_them() {
    let mut g = gatherer();
    let why = |g: &Gatherer| match g.cases_part() {
        Part::None { why } => why,
        other => panic!("expected none, got {other:?}"),
    };
    assert!(why(&g).contains("only while it shows them"), "{}", why(&g));
    g.want_cases(true);
    assert_eq!(why(&g), "not read yet");
}

#[test]
fn a_refresh_while_the_build_folders_are_walked_starts_no_second_walk() {
    let mut g = gatherer();
    g.builds_started = Some(Instant::now());
    g.walking.store(true, Ordering::Release);
    g.refresh_all();
    assert!(
        g.builds_started.is_some(),
        "the running walk answers the refresh"
    );
    g.walking.store(false, Ordering::Release);
    g.refresh_all();
    assert!(
        g.builds_started.is_none(),
        "with no walk running, a refresh walks again"
    );
}

#[test]
fn a_clock_that_is_set_back_leaves_no_points_of_the_future() {
    let mut g = gatherer();
    g.capabilities = Some(Vec::new());
    let first = g.first();
    g.recent.clear();
    let mut at = |at_ms: u64| {
        let mut status = first.clone();
        status.at_ms = at_ms;
        let points = g.remember(status).recent;
        points.iter().map(|p| p.at_ms).collect::<Vec<_>>()
    };
    at(900_000);
    assert_eq!(at(901_000), [900_000, 901_000]);
    assert_eq!(at(600_000), [600_000], "five minutes back");
    assert_eq!(at(601_000), [600_000, 601_000]);
}

#[test]
fn a_run_that_leaves_the_queue_is_noticed_and_one_that_comes_is_not() {
    let view = |runs: &[&str]| {
        let mut view = crate::wait::tests::view(Vec::new(), Vec::new());
        for run in runs {
            let mut lease = crate::wait::tests::holder("api", None, false);
            lease.run = (*run).to_owned();
            view.running.push(lease);
        }
        Part::Read(view)
    };
    assert!(one_left(&view(&["a", "b"]), &view(&["b"])));
    assert!(!one_left(&view(&["a"]), &view(&["a", "b"])));
    let unread = Part::Unknown { why: "w".into() };
    assert!(!one_left(&view(&["a"]), &unread), "it may still run");
}
