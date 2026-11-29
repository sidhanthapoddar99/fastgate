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
        location: Some("a.rs:1:1".into()),
        cause: vec!["boom".into()],
        cause_cut: false,
        same_cause: vec!["b y".into()],
        same_cause_count: 1,
        rerun: "fast-gate run t --case 'b x'".into(),
        log: "/l".into(),
    };
    let (all, cut) = text(std::slice::from_ref(&f), 30);
    assert!(!cut);
    assert_eq!(all.lines().count(), 5, "{all}");
    let (short, cut) = text(&[f.clone(), f], 6);
    assert!(cut);
    assert_eq!(
        short.lines().count(),
        5,
        "the second failure is left out whole"
    );
    assert!(
        short.ends_with("rerun: fast-gate run t --case 'b x'\n"),
        "{short}"
    );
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
