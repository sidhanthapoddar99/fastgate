//! Per-program passes stored on the same run graph as targets.

use super::asked::files;
use super::*;
use crate::declared::Stamps;
use crate::ordinary::PassCounts;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

impl Case {
    fn program_work(&self, target: &str, case_id: &str, digest: [u8; 32]) -> Work {
        self.fixture
            .store
            .graph_program_work(target, case_id, &digest)
    }

    fn program_row(&self, work: Work, marks: u64, opened: &[InputStamp]) -> Row {
        let origin = Origin {
            run: "run-1".into(),
            work: None,
            evidence: None,
            marks: Some(marks),
            checkout: None,
        };
        let verdict = Verdict {
            counts: PassCounts {
                passed: NonZeroUsize::MIN,
                skipped: 0,
            },
            cases: None,
            left_over: Vec::new(),
        };
        Row::from_parts(
            (work, BTreeMap::new()),
            End::Green,
            (Asked::All, Built::OneWay),
            (Things::default(), Things::default(), true),
            origin,
        )
        .with_verdict(verdict)
        .rests_on(self.root(), [], opened)
    }

    fn program_question(&self, work: Work, marks: u64) -> Question {
        Question {
            work,
            asked: vec![Asked::All],
            builds: Builds {
                sure: vec![Built::OneWay],
                if_held: Vec::new(),
            },
            files: files(self.root(), Arc::new(Stamps::default())),
            max_age: None,
            marks: Some(marks),
            evidence: None,
            purpose: Purpose::Decides,
            here_only: false,
        }
    }
}

#[test]
fn program_passes_round_trip_in_batch_and_isolate_reds_by_program() {
    let case = Case::new();
    let a = case.program_work("c.unit", "bin_a test_a", [1; 32]);
    let b = case.program_work("c.unit", "bin_b test_b", [2; 32]);
    assert!(a.scope().is_program());

    let run1 = case.run(1);
    run1.starts(&[a.clone(), b.clone()]);
    let row_a = case.program_row(a.clone(), 7, &[]);
    let row_b = case.program_row(b.clone(), 7, &[]);
    assert!(row_a.is_program());
    let written = run1.finish(vec![row_a, row_b]);
    assert_eq!(written.len(), 2);
    assert!(written.iter().all(|w| w.kept.is_ok()));

    // An open parent target attempt does not block program lookups.
    let run2 = case.run(2);
    let (target_work, _) = case.work("one");
    run2.start(&target_work);
    let answers = run2.answers(
        vec![
            case.program_question(a.clone(), 7),
            case.program_question(b.clone(), 7),
        ],
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert!(answers[0].is_ok());
    assert!(answers[1].is_ok());

    // A red on program `a` invalidates `a` only, leaving `b` intact.
    run2.reds(&[a.scope().clone()]);
    run2.finish(Vec::new());

    let run3 = case.run(3);
    let answers = run3.answers(
        vec![
            case.program_question(a.clone(), 7),
            case.program_question(b.clone(), 7),
        ],
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert!(answers[0].is_err());
    assert!(answers[1].is_ok());

    // A marks bump (e.g., cache clear or target withdrawal) invalidates `b` too.
    let stale = run3.answers(
        vec![case.program_question(b, 8)],
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert!(stale[0].is_err());
}

#[test]
fn program_pass_checks_opened_files_by_content_and_ties_external_paths() {
    let case = Case::new();
    let opened_path = case.root().join("ignored.txt");
    fs::write(&opened_path, "v1").unwrap();
    let (stamp, _) = InputStamp::compiled_file(opened_path.clone()).unwrap();

    let work = case.program_work("c.unit", "bin_a test_a", [3; 32]);
    let run1 = case.run(1);
    run1.starts(std::slice::from_ref(&work));
    run1.finish(vec![case.program_row(work.clone(), 1, &[stamp])]);

    let run2 = case.run(2);
    let hit = run2.answers(
        vec![case.program_question(work.clone(), 1)],
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert!(hit[0].is_ok());

    // Changing the opened uncovered file invalidates the program pass.
    fs::write(&opened_path, "v2").unwrap();
    let miss = run2.answers(
        vec![case.program_question(work.clone(), 1)],
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert!(miss[0].is_err());

    // An opened file outside the checkout ties the pass to this checkout.
    let outside = crate::test_temp::tempdir();
    let ext = outside.path().join("ext.dat");
    fs::write(&ext, "data").unwrap();
    let (ext_stamp, _) = InputStamp::compiled_file(ext).unwrap();
    let tied_work = case.program_work("c.unit", "bin_ext test_ext", [4; 32]);
    let run3 = case.run(3);
    run3.starts(std::slice::from_ref(&tied_work));
    run3.finish(vec![case.program_row(tied_work.clone(), 1, &[ext_stamp])]);

    let other = Case::in_graph(case.graph.clone());
    let from_other = other.run(4).answers(
        vec![other.program_question(tied_work, 1)],
        (&other.fixture.store, &ReadFiles::default()),
    );
    assert!(from_other[0].is_err());
}
