use super::*;
use crate::CaseId;
use fast_gate_config::{Find, LoadOptions};

const PROJECT: &str = r#"
[step.prepare]
command = ['true']
[step.local]
command = ['true']
[target.assemble]
runner = 'parts'
parts = ['first', 'second']
needs = ['prepare']
[target.first]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['local']
[target.second]
runner = 'command'
selection = 'opt-in'
command = ['true']
[target.consumer]
runner = 'command'
command = ['true']
needs = ['prepare']
[target.peer]
runner = 'command'
command = ['true']
"#;

fn graph(filter: Option<&Filter>, fail_fast: bool) -> Graph<u32> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fast-gate.toml"), PROJECT).unwrap();
    let config = fast_gate_config::load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
        .expect("the fixture config is valid")
        .config;
    let chosen = ["assemble", "consumer", "peer"].map(str::to_owned);
    Graph::select(&config.graph, &chosen, filter, fail_fast).unwrap()
}

fn step(name: &str) -> JobId {
    JobId::Step(name.into())
}

fn target(name: &str) -> JobId {
    JobId::Target(name.into())
}

fn part(name: &str) -> JobId {
    JobId::Part {
        parent: "assemble".into(),
        name: name.into(),
    }
}

#[derive(Default)]
struct Queue {
    submitted: Vec<JobId>,
}

impl Queue {
    fn publish(&mut self, graph: &mut Graph<u32>) {
        graph
            .submit_ready(|id| {
                self.submitted.push(id.clone());
                Ok::<_, ()>(self.submitted.len() as u32)
            })
            .unwrap();
    }

    fn handle(&self, id: &JobId) -> u32 {
        self.submitted.iter().position(|job| job == id).unwrap() as u32 + 1
    }

    fn retired(
        &self,
        graph: &mut Graph<u32>,
        id: &JobId,
        result: Completion,
    ) -> Option<StopReason> {
        graph
            .observe(id, self.handle(id), Observation::Finished(result))
            .unwrap()
    }
}

#[test]
fn independent_jobs_publish_before_any_grant_and_a_shared_step_unlocks_each_consumer_once() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    assert_eq!(graph.state(&part("first")), Some(State::Waiting));
    assert_eq!(graph.state(&part("second")), Some(State::Waiting));
    queue.publish(&mut graph);
    assert_eq!(
        queue.submitted,
        [step("local"), step("prepare"), target("peer")]
    );
    queue.publish(&mut graph);
    assert_eq!(
        queue.submitted.len(),
        3,
        "waiting for terminal queue evidence"
    );

    assert_eq!(
        queue.retired(&mut graph, &step("prepare"), Completion::Passed),
        None
    );
    assert_eq!(graph.state(&part("second")), Some(State::Ready));
    assert_eq!(graph.state(&part("first")), Some(State::Waiting));
    queue.publish(&mut graph);
    assert_eq!(&queue.submitted[3..], &[part("second"), target("consumer")]);
    assert_eq!(
        queue.retired(&mut graph, &step("local"), Completion::Passed),
        None
    );
    queue.publish(&mut graph);
    assert_eq!(queue.submitted.last(), Some(&part("first")));
    assert_eq!(queue.submitted.len(), 6);
}

#[test]
fn an_exact_part_filter_never_submits_the_other_parts_private_step() {
    let mut graph = graph(Some(&Filter::Case(CaseId("second::example".into()))), true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    assert_eq!(queue.submitted, [step("prepare"), target("peer")]);
    assert_eq!(graph.state(&part("first")), None);
    assert_eq!(graph.state(&step("local")), None);
}

#[test]
fn an_early_verified_failure_fences_ready_work_and_keeps_exact_sibling_outcomes() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let peer = target("peer");
    let handle = queue.handle(&peer);
    assert_eq!(
        graph.observe(&peer, handle, Observation::CaseFailed),
        Ok(Some(StopReason::CaseFailure))
    );
    assert_eq!(
        queue.retired(&mut graph, &step("prepare"), Completion::Stopped),
        None
    );
    assert_eq!(
        queue.retired(&mut graph, &step("local"), Completion::NotRun),
        None
    );
    assert_eq!(
        graph.state(&part("second")),
        Some(State::Blocked(&step("prepare")))
    );
    queue.publish(&mut graph);
    assert_eq!(queue.submitted.len(), 3);
    assert_eq!(
        queue.retired(
            &mut graph,
            &peer,
            Completion::Failed(StopReason::CaseFailure)
        ),
        None
    );
    assert_eq!(
        graph.state(&step("prepare")),
        Some(State::Finished(Completion::Stopped))
    );
    assert_eq!(
        graph.state(&step("local")),
        Some(State::Finished(Completion::NotRun))
    );
}

#[test]
fn opting_out_keeps_independent_work_eligible_but_a_failed_need_stays_blocked() {
    let mut graph = graph(None, false);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let failed = step("local");
    assert_eq!(
        queue.retired(
            &mut graph,
            &failed,
            Completion::Failed(StopReason::CaseFailure)
        ),
        None
    );
    assert_eq!(
        queue.retired(&mut graph, &step("prepare"), Completion::Passed),
        None
    );
    queue.publish(&mut graph);
    assert_eq!(&queue.submitted[3..], &[part("second"), target("consumer")]);
    assert_eq!(graph.state(&part("first")), Some(State::Blocked(&failed)));
}

#[test]
fn build_or_evidence_failures_fence_new_work_under_either_policy() {
    for fail_fast in [false, true] {
        for (outcome, reason) in [
            (
                Completion::Failed(StopReason::BuildFailure),
                StopReason::BuildFailure,
            ),
            (Completion::Unjudged, StopReason::CouldNotRun),
        ] {
            let mut graph = graph(None, fail_fast);
            let mut queue = Queue::default();
            queue.publish(&mut graph);
            assert_eq!(
                queue.retired(&mut graph, &target("peer"), outcome),
                Some(reason)
            );
            queue.retired(&mut graph, &step("prepare"), Completion::Passed);
            assert_eq!(graph.state(&part("second")), Some(State::NotRun(reason)));
            queue.publish(&mut graph);
            assert_eq!(queue.submitted.len(), 3);
        }
    }
}

#[test]
fn foreign_duplicate_and_contradictory_events_release_no_dependency() {
    let mut graph = graph(None, false);
    let prepare = step("prepare");
    let pass = Observation::Finished(Completion::Passed);
    assert_eq!(
        graph.observe(&prepare, 1, pass),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(
        graph.observe(&step("missing"), 1, pass),
        Err(EventError::UnknownJob)
    );
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let wrong = queue.handle(&step("local"));
    let correct = queue.handle(&prepare);
    assert_eq!(
        graph.observe(&prepare, wrong, pass),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(
        graph.observe(&prepare, correct, Observation::CaseFailed),
        Ok(None)
    );
    assert_eq!(
        graph.observe(&prepare, correct, Observation::CaseFailed),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(
        graph.observe(&prepare, correct, pass),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(
        graph.observe(&prepare, correct, Observation::Finished(Completion::NotRun)),
        Err(EventError::UnexpectedEvent)
    );
    let failure = Observation::Finished(Completion::Failed(StopReason::CaseFailure));
    assert_eq!(graph.observe(&prepare, correct, failure), Ok(None));
    assert_eq!(
        graph.observe(&prepare, correct, failure),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(graph.state(&part("second")), Some(State::Blocked(&prepare)));
}

#[test]
fn a_submit_error_preserves_outstanding_work_and_closes_the_graph() {
    let mut graph = graph(None, true);
    let mut attempts = Vec::new();
    assert_eq!(
        graph.submit_ready(|id| {
            attempts.push(id.clone());
            if attempts.len() == 1 {
                Ok(1)
            } else {
                Err("store failed")
            }
        }),
        Err((step("prepare"), "store failed"))
    );
    assert_eq!(graph.state(&step("prepare")), Some(State::Ready));
    graph.reject_submission(&step("prepare")).unwrap();
    assert_eq!(
        graph.reject_submission(&step("prepare")),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(attempts, [step("local"), step("prepare")]);
    assert_eq!(graph.state(&step("local")), Some(State::Submitted));
    assert_eq!(
        graph.state(&step("prepare")),
        Some(State::Finished(Completion::Unjudged))
    );
    assert_eq!(
        graph.state(&target("peer")),
        Some(State::NotRun(StopReason::CouldNotRun))
    );
    assert_eq!(
        graph.observe(&step("local"), 1, Observation::Finished(Completion::NotRun)),
        Ok(None)
    );
}

#[test]
fn a_fence_observed_during_publication_keeps_the_exact_failure_trigger() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let producer = step("prepare");
    queue.retired(&mut graph, &producer, Completion::Passed);
    let (refused, ()) = graph
        .submit_ready(|_| -> Result<u32, ()> { Err(()) })
        .unwrap_err();
    let trigger = target("peer");
    assert_eq!(
        graph.observe(&trigger, queue.handle(&trigger), Observation::CaseFailed),
        Ok(Some(StopReason::CaseFailure))
    );
    graph.reject_submission(&refused).unwrap();
    assert_eq!(graph.stopped(), Some((&trigger, StopReason::CaseFailure)));
    assert_eq!(
        graph.state(&producer),
        Some(State::Finished(Completion::Passed))
    );
    assert_eq!(
        graph.state(&refused),
        Some(State::Finished(Completion::Unjudged))
    );
    assert_eq!(
        graph.state(&target("consumer")),
        Some(State::NotRun(StopReason::CaseFailure))
    );
}

#[test]
fn a_retry_replaces_only_its_first_registration_and_keeps_dependents_waiting() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let producer = step("prepare");
    let old = queue.handle(&producer);
    assert_eq!(
        graph.retry(&producer, old + 100),
        Err(EventError::UnexpectedEvent)
    );
    graph.retry(&producer, old).unwrap();
    assert_eq!(graph.state(&producer), Some(State::Ready));
    assert_eq!(graph.state(&target("consumer")), Some(State::Waiting));
    queue.publish(&mut graph);
    let retry = queue.submitted.len() as u32;
    assert_eq!(queue.submitted.last(), Some(&producer));
    assert_eq!(
        graph.retry(&producer, retry),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(
        graph.observe(&producer, old, Observation::Finished(Completion::Passed)),
        Err(EventError::UnexpectedEvent)
    );
    graph
        .observe(&producer, retry, Observation::Finished(Completion::Passed))
        .unwrap();
    assert_eq!(graph.state(&target("consumer")), Some(State::Ready));
}

#[test]
fn a_refused_retry_does_not_unlock_the_dependents() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let producer = step("prepare");
    graph.retry(&producer, queue.handle(&producer)).unwrap();
    graph.reject_submission(&producer).unwrap();
    assert_eq!(
        graph.state(&target("consumer")),
        Some(State::Blocked(&producer))
    );
}
