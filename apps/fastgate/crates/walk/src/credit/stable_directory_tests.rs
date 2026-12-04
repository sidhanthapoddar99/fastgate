use super::*;
use crate::{Certified, Enrolment, Roots, enrol_reads, walked::Collect};
use fastgate_answer::NoLease;
use fastgate_tree::ShapeBuilder;
use std::fs;

#[test]
fn a_written_directory_needs_a_matching_prelaunch_pin() {
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    fs::create_dir_all(&runtime).unwrap();
    let temp = tempfile::tempdir_in(runtime).unwrap();
    let checkout = temp.path().canonicalize().unwrap();
    let target = checkout.join("target-files");
    let path = target.join("debug");
    fs::create_dir_all(&path).unwrap();
    let roots = Roots::new(&checkout)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let label = roots.label(&path).unwrap();
    let mut candidate = ShapeBuilder::new();
    candidate.ask(&label, Ask::STAT).unwrap();
    let candidate = candidate.finish().unwrap();
    let mut memo = Memo::new();
    let enrolment = Enrolment {
        candidates: &[&candidate],
        ..Enrolment::default()
    };
    let before = enrol_reads(&roots, enrolment, &mut memo, &NoLease).unwrap();
    let mut start = RunStart::now().unwrap();
    start.coarse = Coarse::from_nanos(i64::MIN);
    fs::create_dir(path.join("new-child")).unwrap();
    let walked = directory_walk(&roots, &target, &path);
    let stamps = BTreeMap::from([(
        roots.label(&target).unwrap(),
        Live::new()
            .unwrap()
            .pinned_directory(&target)
            .unwrap()
            .unwrap(),
    )]);
    let proof = |host_before| RunCredit {
        start,
        sealed_before: &stamps,
        host_before,
        allow_old_external: false,
    };
    assert!(matches!(
        walked.credit(proof(None), &mut memo, &NoLease).unwrap(),
        Credit::ShapeOnly { uncredited, .. } if uncredited == [label]
    ));
    assert!(matches!(
        walked
            .credit(proof(Some(&before)), &mut memo, &NoLease)
            .unwrap(),
        Credit::Credited { .. }
    ));
}

fn directory_walk(roots: &Roots, target: &Path, directory: &Path) -> Walked {
    let mut live = Live::new().unwrap();
    let mut collect = Collect::new(roots);
    for (path, ask) in [(target, Ask::ENTER), (directory, Ask::STABLE_DIRECTORY)] {
        let trail = live.resolve(path, LastLink::Stop).unwrap();
        let Ending::Found { spot, stamp } = trail.end else {
            panic!("expected stable test directory");
        };
        let label = collect
            .observe(&spot, Seen::Present(Present::new(stamp, None)))
            .unwrap();
        collect.ask(&label, ask).unwrap();
    }
    collect
        .finish(&live, Certified::default(), Moment::now().unwrap())
        .unwrap()
}
