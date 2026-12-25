use super::*;
use crate::CaseId;
use fastgate_workspace::config::{Config, Find, LoadOptions, test_project};

mod steps;

/// `assemble` is a group over two projects, which runs as one part for each of them.
const SUITE: &str = "language: go
root: [first, second]
paths: ['**']
test: { assemble: {} }
custom:
  consumer: { type: test, run: ['true'] }
  peer: { type: test, run: ['true'] }
";

fn project() -> (Config, [String; 3]) {
    project_of(SUITE)
}

/// The project whose one boundary `suite` is `text`, and the three checks that a run asks for.
fn project_of(text: &str) -> (Config, [String; 3]) {
    let dir = tempfile::tempdir().unwrap();
    test_project::write(dir.path(), &[("boundaries/suite.yaml", text)]);
    let options = LoadOptions::files_only(Find::Upward(dir.path().into()));
    let loaded = fastgate_workspace::config::load(&options).expect("the fixture config is valid");
    let chosen = ["assemble", "consumer", "peer"].map(|name| format!("suite.{name}"));
    (loaded.config, chosen)
}

fn graph(filter: Option<&Filter>, fail_fast: bool) -> Graph<u32> {
    let (config, chosen) = project();
    Graph::select(&config.graph, &chosen, filter, fail_fast).unwrap()
}

fn target(name: &str) -> JobId {
    JobId::Target(format!("suite.{name}"))
}

fn part(name: &str) -> JobId {
    JobId::Part {
        parent: "suite.assemble".into(),
        name: format!("suite.assemble-{name}"),
    }
}

#[derive(Default)]
struct Queue {
    submitted: Vec<JobId>,
}

impl Queue {
    fn publish(&mut self, graph: &mut Graph<u32>) {
        self.publish_where(graph, |_| true);
    }

    fn publish_where(&mut self, graph: &mut Graph<u32>, eligible: impl Fn(&JobId) -> bool) {
        graph
            .submit_ready_where(eligible, |id| {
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
fn every_job_publishes_once_before_any_grant_and_only_where_it_is_eligible() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let peer = target("peer");
    queue.publish_where(&mut graph, |id| *id == peer);
    assert_eq!(graph.state(&peer), Some(State::Submitted));
    assert_eq!(graph.state(&part("first")), Some(State::Ready));
    queue.publish(&mut graph);
    queue.publish(&mut graph);
    let all = [peer, part("first"), part("second"), target("consumer")];
    assert_eq!(queue.submitted, all);
}

#[test]
fn an_exact_part_filter_never_selects_the_other_part() {
    let filter = Filter::Case(CaseId("suite.assemble-second::example".into()));
    let mut graph = graph(Some(&filter), true);
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let left = [part("second"), target("consumer"), target("peer")];
    assert_eq!(queue.submitted, left);
    assert_eq!(graph.state(&part("first")), None);
}

#[test]
fn an_early_verified_failure_fences_ready_work_and_keeps_exact_sibling_outcomes() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let (peer, first) = (target("peer"), part("first"));
    queue.publish_where(&mut graph, |id| *id == peer || *id == first);
    assert_eq!(
        graph.observe(&peer, queue.handle(&peer), Observation::CaseFailed),
        Ok(Some(StopReason::CaseFailure))
    );
    assert_eq!(
        queue.retired(&mut graph, &first, Completion::Stopped),
        None,
        "only the first failure closes the graph"
    );
    queue.publish(&mut graph);
    assert_eq!(queue.submitted.len(), 2);
    let failed = Completion::Failed(StopReason::CaseFailure);
    assert_eq!(queue.retired(&mut graph, &peer, failed), None);
    assert_eq!(graph.stopped(), Some((&peer, StopReason::CaseFailure)));
    assert_eq!(
        graph.state(&first),
        Some(State::Finished(Completion::Stopped))
    );
    assert_eq!(
        graph.state(&part("second")),
        Some(State::NotRun(StopReason::CaseFailure))
    );
}

#[test]
fn opting_out_keeps_the_other_jobs_eligible_after_a_case_failure() {
    let mut graph = graph(None, false);
    let mut queue = Queue::default();
    let peer = target("peer");
    queue.publish_where(&mut graph, |id| *id == peer);
    let failed = Completion::Failed(StopReason::CaseFailure);
    assert_eq!(queue.retired(&mut graph, &peer, failed), None);
    queue.publish(&mut graph);
    assert_eq!(queue.submitted.len(), 4);
}

#[test]
fn a_case_without_a_verdict_stops_the_others_only_when_a_failure_would() {
    for (fail_fast, stop) in [(true, Some(StopReason::CouldNotRun)), (false, None)] {
        let mut graph = graph(None, fail_fast);
        let mut queue = Queue::default();
        let peer = target("peer");
        queue.publish_where(&mut graph, |id| *id == peer);
        let ended = queue.retired(&mut graph, &peer, Completion::Unjudged);
        assert_eq!(ended, stop);
        queue.publish(&mut graph);
        assert_eq!(queue.submitted.len() > 1, stop.is_none());
    }
}

#[test]
fn build_or_evidence_failures_fence_new_work_under_either_policy() {
    for fail_fast in [false, true] {
        for (outcome, reason) in [
            (
                Completion::Failed(StopReason::BuildFailure),
                StopReason::BuildFailure,
            ),
            (Completion::NotRun, StopReason::CouldNotRun),
        ] {
            let mut graph = graph(None, fail_fast);
            let mut queue = Queue::default();
            let peer = target("peer");
            queue.publish_where(&mut graph, |id| *id == peer);
            assert_eq!(queue.retired(&mut graph, &peer, outcome), Some(reason));
            assert_eq!(graph.state(&part("second")), Some(State::NotRun(reason)));
            queue.publish(&mut graph);
            assert_eq!(queue.submitted.len(), 1);
        }
    }
}

#[test]
fn foreign_duplicate_and_contradictory_events_change_no_job() {
    let mut graph = graph(None, false);
    let consumer = target("consumer");
    let pass = Observation::Finished(Completion::Passed);
    let refused = Err(EventError::UnexpectedEvent);
    assert_eq!(graph.observe(&consumer, 1, pass), refused, "not submitted");
    assert_eq!(
        graph.observe(&target("missing"), 1, pass),
        Err(EventError::UnknownJob)
    );
    let mut queue = Queue::default();
    queue.publish(&mut graph);
    let wrong = queue.handle(&target("peer"));
    let correct = queue.handle(&consumer);
    assert_eq!(graph.observe(&consumer, wrong, pass), refused);
    assert_eq!(graph.state(&consumer), Some(State::Submitted));
    let case = Observation::CaseFailed;
    assert_eq!(graph.observe(&consumer, correct, case), Ok(None));
    for event in [
        case,
        pass,
        Observation::Finished(Completion::Filtered),
        Observation::Finished(Completion::NotRun),
    ] {
        assert_eq!(graph.observe(&consumer, correct, event), refused);
        assert_eq!(graph.state(&consumer), Some(State::Submitted));
    }
    let failure = Completion::Failed(StopReason::CaseFailure);
    let failed = Observation::Finished(failure);
    assert_eq!(graph.observe(&consumer, correct, failed), Ok(None));
    for event in [failed, pass] {
        assert_eq!(graph.observe(&consumer, correct, event), refused);
    }
    assert_eq!(graph.state(&consumer), Some(State::Finished(failure)));
}

#[test]
fn a_submit_error_preserves_outstanding_work_and_closes_the_graph() {
    let mut graph = graph(None, true);
    let mut attempts = Vec::new();
    let (first, second) = (part("first"), part("second"));
    assert_eq!(
        graph.submit_ready_where(
            |_| true,
            |id| {
                attempts.push(id.clone());
                if attempts.len() == 1 {
                    Ok(1)
                } else {
                    Err("store failed")
                }
            }
        ),
        Err((second.clone(), "store failed"))
    );
    assert_eq!(graph.state(&second), Some(State::Ready));
    graph.reject_submission(&second).unwrap();
    assert_eq!(
        graph.reject_submission(&second),
        Err(EventError::UnexpectedEvent)
    );
    assert_eq!(attempts, [first.clone(), second.clone()]);
    assert_eq!(graph.state(&first), Some(State::Submitted));
    assert_eq!(
        graph.state(&second),
        Some(State::Finished(Completion::Unjudged))
    );
    assert_eq!(
        graph.state(&target("peer")),
        Some(State::NotRun(StopReason::CouldNotRun))
    );
    assert_eq!(
        graph.observe(&first, 1, Observation::Finished(Completion::NotRun)),
        Ok(None)
    );
}

#[test]
fn a_fence_observed_during_publication_keeps_the_exact_failure_trigger() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let trigger = target("peer");
    queue.publish_where(&mut graph, |id| *id == trigger);
    let (refused, ()) = graph
        .submit_ready_where(|_| true, |_| -> Result<u32, ()> { Err(()) })
        .unwrap_err();
    assert_eq!(
        graph.observe(&trigger, queue.handle(&trigger), Observation::CaseFailed),
        Ok(Some(StopReason::CaseFailure))
    );
    graph.reject_submission(&refused).unwrap();
    assert_eq!(graph.stopped(), Some((&trigger, StopReason::CaseFailure)));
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
fn only_a_ready_job_finishes_as_reused_and_it_never_publishes() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let (reused, peer) = (target("consumer"), target("peer"));
    assert_eq!(graph.reuse(&reused), Ok(()));
    assert_eq!(
        graph.state(&reused),
        Some(State::Finished(Completion::Passed))
    );
    assert_eq!(graph.stopped(), None, "a reused pass stops nothing");
    assert_eq!(graph.reuse(&reused), Err(EventError::UnexpectedEvent));
    assert_eq!(
        graph.reuse(&target("absent")),
        Err(EventError::UnknownJob),
        "only a selected job is reused"
    );
    queue.publish(&mut graph);
    assert_eq!(
        queue.submitted,
        [part("first"), part("second"), peer.clone()]
    );
    assert_eq!(graph.reuse(&peer), Err(EventError::UnexpectedEvent));
    queue.retired(
        &mut graph,
        &part("first"),
        Completion::Failed(StopReason::CaseFailure),
    );
    queue.retired(&mut graph, &peer, Completion::Passed);
    assert_eq!(graph.reuse(&peer), Err(EventError::UnexpectedEvent));
}

#[test]
fn a_stopped_run_reuses_nothing_more() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let peer = target("peer");
    queue.publish_where(&mut graph, |id| *id == peer);
    queue.retired(
        &mut graph,
        &peer,
        Completion::Failed(StopReason::CaseFailure),
    );
    let waiting = target("consumer");
    assert_eq!(graph.reuse(&waiting), Err(EventError::UnexpectedEvent));
    assert_eq!(
        graph.state(&waiting),
        Some(State::NotRun(StopReason::CaseFailure))
    );
}

#[test]
fn shared_preparation_blocks_only_consumers_even_with_fail_fast() {
    let mut graph = graph(None, true);
    let mut queue = Queue::default();
    let peer = target("peer");
    queue.publish_where(&mut graph, |id| *id == peer);
    assert_eq!(queue.retired(&mut graph, &peer, Completion::Blocked), None);
    assert_eq!(
        graph.state(&peer),
        Some(State::Finished(Completion::Blocked))
    );
    queue.publish(&mut graph);
    assert_eq!(queue.submitted.len(), 4);
}

#[test]
fn measured_dispatch_publishes_longest_first_and_keeps_untimed_order() {
    let mut graph = graph(None, false);
    let mut queue = Queue::default();
    graph.longest_first(|id| {
        let seconds = match id.run_name() {
            "suite.consumer" => 3,
            "suite.peer" => 30,
            _ => return None,
        };
        Some(std::time::Duration::from_secs(seconds))
    });
    queue.publish(&mut graph);
    assert_eq!(
        queue.submitted,
        [
            target("peer"),
            target("consumer"),
            part("first"),
            part("second")
        ]
    );
}

#[test]
fn a_job_waits_for_the_earlier_ones_of_its_run_until_they_end() {
    let after = |text: &str, name: &str, first: &str| {
        let head = format!("  {name}: {{");
        assert!(text.contains(&head), "{text}");
        text.replace(&head, &format!("{head} after: [{first}],"))
    };
    let text = after(&after(SUITE, "consumer", "peer"), "peer", "assemble");
    let (config, chosen) = project_of(&text);
    let select =
        |targets: &[String]| Graph::<u32>::select(&config.graph, targets, None, false).unwrap();
    let order = |graph: &Graph<u32>| {
        let names = graph.nodes().map(|id| id.run_name().to_owned());
        names.collect::<Vec<_>>()
    };
    let turn = [
        "suite.assemble-first",
        "suite.assemble-second",
        "suite.peer",
        "suite.consumer",
    ];
    let mut graph = select(&chosen);
    assert_eq!(order(&graph), turn);
    let targets = config.graph.in_turn(&chosen);
    assert_eq!(targets, ["suite.assemble", "suite.peer", "suite.consumer"]);
    // What waits for a job counts for it, so a long one never stands before what it waits for.
    graph.longest_first(|id| {
        let mut seconds = turn.iter().zip([5, 1, 2, 9]);
        let found = seconds.find(|(name, _)| **name == id.run_name());
        found.map(|(_, seconds)| Duration::from_secs(seconds))
    });
    assert_eq!(order(&graph), turn);
    let waits = |graph: &Graph<u32>, name: &str| {
        let id = target(name);
        (graph.waits(&id), graph.may_prepare(&id))
    };
    assert_eq!(waits(&graph, "peer"), (true, false), "nothing has started");
    let mut queue = Queue::default();
    queue.publish_where(&mut graph, |id| id.names().0 == "suite.assemble");
    assert_eq!(waits(&graph, "peer"), (true, true), "both parts run");
    assert_eq!(waits(&graph, "consumer"), (true, false));
    queue.retired(&mut graph, &part("first"), Completion::Passed);
    assert_eq!(waits(&graph, "peer"), (true, true), "one part still runs");
    let red = Completion::Failed(StopReason::CaseFailure);
    queue.retired(&mut graph, &part("second"), red);
    assert_eq!(
        waits(&graph, "peer"),
        (false, true),
        "a red one has ended too"
    );
    graph.reuse(&target("peer")).unwrap();
    assert_eq!(waits(&graph, "consumer"), (false, true), "a pass is an end");
    // Nobody waits for a target that is not part of the run.
    assert!(!select(&chosen[1..2]).waits(&target("consumer")));
}
