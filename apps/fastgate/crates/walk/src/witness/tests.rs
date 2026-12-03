use super::*;
use crate::{Certified, Roots, walk};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use std::fs;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

fn fixture() -> TempDir {
    let runtime = PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime"));
    fs::create_dir_all(&runtime).unwrap();
    tempfile::Builder::new()
        .prefix("witness-")
        .tempdir_in(runtime)
        .unwrap()
}

fn observed(roots: &Roots, name: &str) -> Walked {
    let checkout = roots.checkout().to_owned();
    let input = checkout.join("input");
    let question = Question {
        order: 0,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Cwd(checkout.clone()),
        path: name.into(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::Path(input)),
    };
    let log = QuestionLog::from_parts(checkout.clone(), checkout, vec![question], vec![], 0);
    walk(&[log], roots, Certified::default()).expect("walk")
}

#[test]
fn a_witness_path_missing_from_the_shape_is_a_recorder_fault() {
    let fixture = fixture();
    let roots = Roots::new(fixture.path()).unwrap();
    fs::write(roots.checkout().join("input"), "seen by the recorder").unwrap();
    fs::write(roots.checkout().join("other"), "seen by the witness").unwrap();
    let walked = observed(&roots, "input");
    let error = walked.audit_witness(&["other".into()]).unwrap_err();
    assert_eq!(error.code.id, "FG6051");
    assert_eq!(error.exit_code(), 3);
    assert!(error.cause.ends_with("/other"));
}

#[test]
fn the_witness_cannot_hide_a_missing_link_behind_a_recorded_target() {
    let fixture = fixture();
    let roots = Roots::new(fixture.path()).unwrap();
    let input = roots.checkout().join("input");
    fs::write(&input, "file").unwrap();
    symlink("input", roots.checkout().join("link")).unwrap();
    let direct = observed(&roots, "input");
    assert!(direct.audit_witness(&[input]).is_ok());
    assert_eq!(
        direct
            .audit_witness(&["link".into()])
            .unwrap_err()
            .exit_code(),
        3
    );
    let via_link = observed(&roots, "link");
    assert!(via_link.audit_witness(&["link".into()]).is_ok());
}
