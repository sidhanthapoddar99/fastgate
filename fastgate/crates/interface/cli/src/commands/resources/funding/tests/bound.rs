//! What the claims of a run hang on: the memory that the machine gives a service, and the checks that
//! the run takes.
use super::files::{COMMAND, WATCHED, project};
use super::*;
use fastgate_run::session::resource_order::Stop;
use std::path::Path;

fn loaded(root: &Path, memory: &str) -> Loaded {
    let checks: [(&str, &[&str]); 2] = [("small", &[]), ("web", &["web"])];
    project(root, memory, &[("web", WATCHED)], (COMMAND, &checks))
}

/// The coordinator and its workers must charge a service the same.
#[test]
fn the_seal_of_a_worker_binds_the_memory_of_a_service() {
    let dir = tempfile::tempdir().unwrap();
    let seal = |memory| {
        crate::frame::worker::Recipe::new(
            &loaded(dir.path(), memory),
            &fastgate_schedule::Limits::test_defaults(),
            &Default::default(),
        )
    };
    assert!(seal("3GiB") != seal("4GiB"));
}

#[test]
fn only_a_check_that_uses_a_service_claims_one() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = loaded(dir.path(), "3GiB");
    let claims = requests(&loaded, ["api.small", "api.web"].map(job).into_iter(), None);
    let of: Vec<_> = claims.iter().map(|(id, _)| id).collect();
    assert_eq!(of, [&job("api.web")]);
}

#[test]
fn a_target_that_may_not_start_says_what_its_service_lacks() {
    let stop = |a, b, memory| {
        let jobs = vec![(job("a"), a), (job("b"), b)];
        let mut claims = Claims::new(jobs, memory, false).unwrap();
        let first = claims.ready()[0].clone();
        claims.begin(&first).unwrap();
        claims.stop()
    };
    assert_eq!(stop(claim(&["x"]), claim(&["y"]), 2), None);
    assert_eq!(stop(claim(&["x"]), claim(&["y"]), 1), Some(Stop::Memory));
    let places = Claim {
        limited: [("kept".to_owned(), (2, 3))].into(),
        ..Default::default()
    };
    assert_eq!(stop(places.clone(), places, 9), Some(Stop::Copies));
}
