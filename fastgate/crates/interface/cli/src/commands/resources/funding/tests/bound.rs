//! What the claims of a run hang on: the memory that the machine gives a service, and the cases that
//! the run takes.
use super::*;
use fastgate_run::session::resource_order::Stop;
use fastgate_run::{CaseId, contract::Filter};
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;
use std::path::Path;

fn loaded(root: &Path, memory: &str) -> Loaded {
    let step = "[{run: ['true']}]";
    let machine = format!("[resources]\ncontainer-memory='{memory}'");
    for (path, text) in [
        ("fastgate.toml", ""),
        ("home/fastgate.toml", &machine),
        (
            ".fastgate/resources/web.yaml",
            &format!("inputs: []\nstart: {step}\nready: {step}\nstop: []"),
        ),
        (
            ".fastgate/boundaries/suite.toml",
            "paths=['**']\n[target.mix]\nrunner='parts'\nparts=['small','api']\n\
             [target.small]\nselection='opt-in'\nrunner='command'\ncommand=['true']\n\
             [target.api]\nselection='opt-in'\nrunner='pytest'\nsplit=false\nresources=['web']",
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    fastgate_workspace::config::load(&options).unwrap()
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
fn a_part_that_a_filter_leaves_out_claims_no_service() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = loaded(dir.path(), "3GiB");
    let claims = |filter: Option<&Filter>| {
        let leaves = loaded.config.graph.leaves("mix").unwrap();
        requests(&loaded, leaves.iter().map(|leaf| leaf.id.clone()), filter).len()
    };
    assert_eq!(claims(None), 1);
    let filter = Filter::Case(CaseId("small::small".into()));
    assert_eq!(claims(Some(&filter)), 0);
}

#[test]
fn a_target_that_may_not_start_says_what_its_service_lacks() {
    let stop = |claim: Claim, memory| {
        let jobs = vec![(job("a"), claim.clone()), (job("b"), claim)];
        let mut claims = Claims::new(jobs, memory, false).unwrap();
        let first = claims.ready()[0].clone();
        claims.begin(&first).unwrap();
        claims.stop()
    };
    assert_eq!(stop(claim(&[], 1), 2), None);
    assert_eq!(stop(claim(&[], 2), 3), Some(Stop::Memory));
    let places = Claim {
        limited: [("kept".to_owned(), (2, 3))].into(),
        ..Default::default()
    };
    assert_eq!(stop(places, 9), Some(Stop::Copies));
}
