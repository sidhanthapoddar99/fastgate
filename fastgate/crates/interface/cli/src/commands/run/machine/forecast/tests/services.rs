//! Width measurements shared between commands, with and without reuse.
use super::super::super::request;
use super::*;
use crate::commands::ladder::Admission;
use crate::commands::run::rung;
use fastgate_schedule::model::Growth;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;

struct Fixture {
    loaded: Loaded,
    project: ProjectId,
    queue: Queue,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let boundary = "paths: ['**']
custom:
  unit: { type: test, run: ['true'], reads: [], parallel: true, resources: [store.db] }
  other: { type: test, run: ['true'], reads: [] }
";
        let service = "services:
  db: { run: [{ run: ['true'], background: true }], ready: ['true'], reads: [] }
";
        test_project::write(
            root,
            &[
                ("boundaries/api.yaml", boundary),
                ("resources/store.yaml", service),
            ],
        );
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.to_owned()))).unwrap();
        Self {
            loaded,
            project: ProjectId::explicit("fixture").unwrap(),
            queue: queue(root),
            _dir: dir,
        }
    }

    fn measure(&self, selected: &[String], legacy: bool, peak: u64, threads: u32) {
        let picked = crate::runview::named(&self.loaded, selected).unwrap();
        let (run, checkout) = (RunId::generate(), Checkout::new(&self.loaded.root));
        let work = rung::work(&self.loaded, &self.project, &picked, &run, &checkout);
        let mut request = request(&self.queue, &work).unwrap();
        if legacy {
            request.target = "gate".into();
        }
        let old = key(&work, &request).unwrap().for_target(&request.target);
        let history = self.queue.size_from_history(&mut request, &old).unwrap();
        history.record_whole(used(peak), Some(threads)).unwrap();
    }

    fn start(
        &self,
        selected: &[String],
        cap: Cap,
    ) -> (Growth, fastgate_queue::history::WorkloadHistory) {
        let picked = crate::runview::named(&self.loaded, &["api.unit".into()]).unwrap();
        let home = Home::fixture(self.loaded.root.join("home"));
        let admission = Admission {
            cap,
            test_only: false,
            raise: None,
        };
        let (request, history) = rung::gate_request(
            (&self.queue, &home),
            &self.loaded,
            &self.project,
            (&picked, selected),
            &RunId::generate(),
            admission,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(request.ask.service_bytes > 0);
        (request.ask.grow.unwrap(), history.unwrap())
    }
}

/// A change of command keeps a service workload's measured width. A change of thread limit
/// or a stop at the current limit rules that measurement out.
#[test]
fn a_service_run_knows_the_width_of_the_same_tests_under_another_command() {
    let selected = ["api.unit".into()];
    for legacy in [true, false] {
        let fixture = Fixture::new();
        fixture.measure(&selected, legacy, 4 * GIB, 8);
        let (growth, current) = fixture.start(&selected, Cap::default());
        assert_eq!(growth.proven, Some((8, 4 * GIB)), "legacy {legacy}");
        assert_eq!(growth.measured, 5 * GIB / 8);
        let cap = Cap {
            threads: Some(3),
            ..Cap::default()
        };
        assert_eq!(fixture.start(&selected, cap).0.measured, 0);
        current.stopped(8 * GIB, false, None).unwrap();
        assert_eq!(fixture.start(&selected, Cap::default()).0.measured, 0);
    }
}

#[test]
fn a_run_with_reuse_keeps_a_higher_padded_rate_without_the_full_width() {
    let selected = ["api.unit".into(), "api.other".into()];
    let fixture = Fixture::new();
    fixture.measure(&selected, true, 24 * GIB, 8);
    let (growth, _) = fixture.start(&selected, Cap::default());
    assert_eq!(growth.proven, None);
    assert_eq!(growth.measured, 30 * GIB / 8);
    assert_eq!(fixture.start(&selected[..1], Cap::default()).0.measured, 0);
}

/// Light tests can hide a few large workers in the average of a whole run.
#[test]
fn a_heavy_part_never_starts_cheaper_than_its_cold_price_after_reuse() {
    let selected = ["api.unit".into(), "api.other".into()];
    let mut fixture = Fixture::new();
    fixture.queue.probe = Probe::Fixed(Machine::fixed(28, 64 * GIB, 64 * GIB));
    let (cold, _) = fixture.start(&selected, Cap::default());
    fixture.measure(&selected, true, 11 * GIB, 28);
    let (part, _) = fixture.start(&selected, Cap::default());
    assert_eq!(part.proven, None);
    assert_eq!(part.measured, cold.per_thread);
    assert_eq!(16 * GIB / part.measured, 8);
}

#[test]
fn tests_alone_learn_width_but_not_pace_from_a_mixed_run() {
    let selected = ["api.unit".into()];
    let fixture = Fixture::new();
    let (_, mixed) = fixture.start(&selected, Cap::default());
    mixed.record_whole(used(6 * GIB), Some(10)).unwrap();

    let loaded = &fixture.loaded;
    let home = Home::fixture(loaded.root.join("home"));
    let picked = crate::runview::named(loaded, &selected).unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = rung::work(loaded, &fixture.project, &picked, &run, &checkout);
    let queue = &fixture.queue;
    let mut request = request(queue, &work).unwrap();
    let (source, _) =
        super::super::load(queue, &home, &work, &mut request, &mut Vec::new()).unwrap();
    let tests = super::super::fund(queue, &work, &mut request, source)
        .unwrap()
        .unwrap();
    assert_eq!(request.ask.grow.unwrap().proven, Some((10, 6 * GIB)));
    assert_eq!(request.expected_ms, None);
    assert_eq!(tests.usual_ms(), None);
}
