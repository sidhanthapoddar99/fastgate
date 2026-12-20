//! Each move of an export, allowed and refused.

use super::{Export, ExportMove, Progress, Written};

fn step(done: u64) -> ExportMove {
    ExportMove::Step(Progress {
        part: "run-logs".into(),
        done,
        of: 10,
    })
}

fn written() -> Written {
    Written {
        path: "/home/ana/Downloads/fastgate-export-20261212-143207.zip".into(),
        bytes: 1,
        files: 1,
        taken_out: 0,
        left_out: 0,
        note: None,
    }
}

#[test]
fn a_start_begins_the_writing_from_any_state_but_writing() {
    for mut state in [
        Export::NotStarted,
        Export::Wrote(written()),
        Export::Failed("full".into()),
    ] {
        assert!(state.advance(ExportMove::Start));
        assert_eq!(state, Export::Writing(None));
    }
    let mut writing = Export::Writing(None);
    assert!(!writing.advance(ExportMove::Start), "one export at a time");
}

#[test]
fn a_step_is_kept_only_while_the_zip_is_written() {
    let mut state = Export::Writing(None);
    assert!(state.advance(step(3)));
    assert!(matches!(&state, Export::Writing(Some(p)) if p.done == 3));
    for mut idle in [Export::NotStarted, Export::Wrote(written())] {
        assert!(!idle.advance(step(4)));
    }
}

#[test]
fn the_answer_ends_the_writing_with_the_zip_or_why_not() {
    let mut state = Export::Writing(None);
    assert!(state.advance(ExportMove::Done(Ok(written()))));
    assert_eq!(state, Export::Wrote(written()));
    let mut failing = Export::Writing(None);
    assert!(failing.advance(ExportMove::Done(Err("full".into()))));
    assert_eq!(failing, Export::Failed("full".into()));
    assert!(!Export::NotStarted.advance(ExportMove::Done(Ok(written()))));
}
