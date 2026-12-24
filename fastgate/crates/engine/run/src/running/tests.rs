use super::{Last, Long, Looks, Running, Told};
use crate::case::CaseId;
use crate::contract::CasePriority;
use fastgate_base::sync::lock;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CAP: Duration = Duration::from_secs(900);

fn id(name: &str) -> CaseId {
    CaseId(name.into())
}

/// Looks at `running` at these seconds from now, then the target ends. What was told, by the names
/// of the tests, and which tests were cut off.
fn told(running: &Running, looks: &[(u64, &dyn Fn())]) -> (Vec<Vec<Long>>, Vec<Long>) {
    let heard = Mutex::new(Vec::new());
    let hears = |told: Told<'_>| {
        assert_eq!((told.target, told.part), ("web", Some("ui")));
        lock(&heard).push(told.tests.to_vec());
    };
    let known = CasePriority {
        case: id("known"),
        last_failed: false,
        p95: Some(Duration::from_millis(400)),
    };
    let look = Looks {
        running,
        target: "web",
        part: Some("ui"),
        history: &[known],
        cap: CAP,
        shown: &|name| name.replace("secret", "•"),
        hears: &hears,
        last: Mutex::new(Last::default()),
    };
    let start = Instant::now();
    for (at, before) in looks {
        before();
        look.look(start + Duration::from_secs(*at));
    }
    let cut = look.end(|id| id.0 == "judged");
    (lock(&heard).clone(), cut)
}

fn names(tests: &[Long]) -> Vec<&str> {
    tests.iter().map(|test| test.test.as_str()).collect()
}

#[test]
fn a_test_that_ends_within_a_second_is_never_told_of() {
    let running = Running::default();
    let fast = || {
        for n in 0..9_000 {
            drop(running.during(&id(&format!("fast {n}"))));
        }
        running.began(id("just began"));
    };
    let ended = || running.ended(&id("just began"));
    let (heard, cut) = told(&running, &[(0, &fast), (30, &ended)]);
    assert!(heard.is_empty() && cut.is_empty(), "{heard:?} {cut:?}");
}

#[test]
fn the_tests_that_run_long_are_told_of_together_whenever_there_are_others() {
    let running = Running::default();
    let both = || {
        running.began(id("known"));
        running.began(id("a secret"));
    };
    let one = || running.ended(&id("known"));
    let looks: [(u64, &dyn Fn()); 5] = [
        (2, &both),
        (3, &|| {}),
        (4, &one),
        // Less than a second later nobody looks.
        (4, &|| running.ended(&id("a secret"))),
        (5, &|| {}),
    ];
    let (heard, cut) = told(&running, &looks);
    let all: Vec<_> = heard.iter().map(|tests| names(tests)).collect();
    assert_eq!(all, [vec!["known", "a •"], vec!["a •"], vec![]]);
    let known = &heard[0][0];
    assert_eq!(
        (known.usual, known.cap),
        (Some(Duration::from_millis(400)), CAP)
    );
    assert!(known.ran >= Duration::from_secs(1), "{known:?}");
    assert_eq!(heard[0][1].usual, None);
    assert!(cut.is_empty());
}

#[test]
fn a_test_whose_process_was_stopped_runs_no_more_and_is_named_at_the_end() {
    let running = Running::default();
    let (starts, stops) = (|| running.began(id("known")), || running.cut(&id("known")));
    let (heard, cut) = told(&running, &[(2, &starts), (4, &stops), (6, &|| {})]);
    let all: Vec<_> = heard.iter().map(|tests| names(tests)).collect();
    assert_eq!(all, [vec!["known"], vec![]]);
    assert_eq!(names(&cut), ["known"]);
    assert_eq!(cut[0].usual, Some(Duration::from_millis(400)));
    std::thread::sleep(Duration::from_millis(30));
    let later = &told(&running, &[]).1[0];
    assert!(later.ran < Duration::from_millis(30), "{later:?}");

    // One with a result of its own says it there.
    running.began(id("judged"));
    running.cut(&id("judged"));
    assert_eq!(names(&told(&running, &[]).1), ["known"]);
    running.ended(&id("judged"));

    // It ran again after its process had died, and ended.
    running.began(id("known"));
    running.ended(&id("known"));
    assert!(told(&running, &[]).1.is_empty());
}

#[test]
fn a_target_that_ends_leaves_no_test_running() {
    let running = Running::default();
    let (heard, _) = told(&running, &[(2, &|| running.began(id("known")))]);
    let all: Vec<_> = heard.iter().map(|tests| names(tests)).collect();
    assert_eq!(all, [vec!["known"], vec![]]);
}
