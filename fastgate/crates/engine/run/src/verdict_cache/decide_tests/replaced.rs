//! A pass that another run stored anew between the two looks of a run.

use super::*;

/// The first look gives the cases and the run that made them, and the second one the files that the
/// build read. From two passes they are of two runs, and the cases may be there no more.
#[test]
fn a_pass_that_another_run_stored_between_the_looks_is_not_taken_for_the_first_one() {
    let names = ["a", "b"].map(str::to_owned).to_vec();
    let checkout = Checkout::new(names, |_| "shared.txt");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    // It started before there was a pass.
    let beside = checkout.claim("beside");
    let mut other = checkout.run(&checkout.home, &beside, &languages);
    other.part_of("other-run");
    let of_a = &checkout.names[..1];
    assert!(other.decide_all(&checkout.asked(of_a)).reused.is_empty());
    other.mark("a.unit", Mark::Start);
    checkout.prime(&checkout.names);

    let run_dir = checkout.claim("check");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    let decided = run.decide_all_with(&checkout.asked(&checkout.names), || {
        let mut report = passing_report(of_a);
        report.targets[0].cases[0].result.id = crate::CaseId("a.unit::renamed".into());
        let finished = other.finish(&report, Ok(()));
        assert!(
            finished.stored.contains("a.unit"),
            "{}",
            finished.notes["a.unit"].why
        );
    });
    let reused: Vec<&str> = decided.reused.keys().map(String::as_str).collect();
    assert_eq!(reused, ["b.unit"]);
    assert!(run.decisions["a.unit"].1.state == VerdictState::Fresh);
}
