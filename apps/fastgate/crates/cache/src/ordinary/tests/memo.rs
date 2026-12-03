//! A caller that credits without running keeps no stat memo.

use super::*;

#[test]
fn a_hit_opened_without_writes_keeps_no_stat_memo_even_once_the_inputs_are_quiet() {
    let fixture = Fixture::new();
    let root = fixture.root.path();
    let input = root.join("input");
    fs::write(&input, "first data").unwrap();
    let selector = fixture.selector("tool", "environment");
    let stamp = fastgate_observe::ordinary::declared_input(
        root,
        input,
        fastgate_observe::InputKind::Content,
    )
    .unwrap();
    fixture
        .results
        .remember(root, &fixture.attempt(), &selector, "first", vec![stamp])
        .unwrap();
    let memo = fixture.results.memo_path(root, &selector);
    let quiet: fn() -> SystemTime = || SystemTime::now() + Duration::from_secs(60);
    let hit = |results: &Results| {
        matches!(
            results.lookup(root, "t", &selector, SampleRate(0)).decision(),
            Lookup::Hit(id) if id == "first"
        )
    };

    let mut silent = Results::open_without_writes(&fixture.home, &fixture.project).unwrap();
    silent.clock = quiet;
    assert!(hit(&silent));
    assert!(!memo.exists(), "a hit opened without writes kept a memo");

    let mut learning = Results::open(&fixture.home, &fixture.project).unwrap();
    learning.clock = quiet;
    assert!(hit(&learning));
    assert!(memo.is_file(), "an ordinary hit learned no memo");
}
