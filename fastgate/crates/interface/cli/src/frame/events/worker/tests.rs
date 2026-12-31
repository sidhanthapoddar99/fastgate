use super::*;
use crate::frame::events::seen::{CaseSeen, Outcome};
use crate::frame::events::{Mode, Plan, Stream};
use crate::runview::failures::Failure;
use crate::runview::model::Planned;
use fastgate_base::progress::State;
use fastgate_link::events::{LINE_LIMIT, write_raw};

fn failed_case(target: &str) -> Seen {
    case_in(target, None)
}

fn case_in(target: &str, part: Option<&str>) -> Seen {
    Seen::Case(Box::new(CaseSeen {
        target: target.into(),
        part: part.map(Into::into),
        case: "case".into(),
        outcome: Outcome::Failed,
        ms: Some(3),
        failure: Some(Failure {
            target: target.into(),
            case: "case".into(),
            status: fastgate_run::CaseStatus::Failed,
            why: None,
            duration_ms: None,
            retries: None,
            location: None,
            cause: vec!["a reported failure".into()],
            cause_cut: false,
            left_running: None,
            same_cause: Vec::new(),
            same_cause_count: 0,
            rerun: "fastgate run target".into(),
            log: "target.log".into(),
        }),
    }))
}

fn notice(run: &str, seen: Seen) -> Observation {
    Observation {
        version: VERSION,
        run: run.into(),
        part: None,
        seen: Some(seen),
        case_failed: false,
        leaf: None,
    }
}

fn planned() -> Stream {
    let stream = Stream::start(Mode::Agent, 0);
    let plan = |name: &str| Planned {
        name: name.into(),
        filter: None,
        median: None,
        cases: None,
        needs: Vec::new(),
    };
    stream.live.plan(Plan {
        limits: Default::default(),
        command: "run",
        targets: vec![plan("target"), plan("other")],
        header: "one named target".into(),
        log: None,
        theme: None,
    });
    stream
}

fn first(stream: &Stream) -> Option<String> {
    let state = stream.live.state.lock().unwrap();
    state.first.as_ref().map(|f| f.case.clone())
}

fn done(stream: &Stream) -> usize {
    let state = stream.live.state.lock().unwrap();
    let model = state.progress.model().expect("a planned run");
    model.snapshot(std::time::Instant::now()).cases.done
}

fn me() -> (u32, u64) {
    fastgate_link::this_process().unwrap()
}

fn channel_on(link: Link, stream: &Stream, part: Option<&str>) -> Channel<'static> {
    let targets = vec!["target".into()];
    Channel::on(
        link,
        Some(&stream.live),
        "run-1",
        targets,
        part.map(Into::into),
    )
    .unwrap()
}

#[test]
fn foreign_peers_and_unowned_frames_never_reach_the_presentation() {
    for &link in Link::every() {
        let stream = planned();
        let (pid, birth) = me();
        let channel = || channel_on(link, &stream, None);
        let line = |run: &str, seen| serde_json::to_vec(&notice(run, seen)).unwrap();

        // The folder of the portable one keeps strangers out before any event is read.
        if link != Link::Portable {
            let mut foreign = channel();
            send(&foreign, &line("run-1", failed_case("target")));
            assert!(!foreign.read(pid.wrapping_add(1), birth));
            assert!(first(&stream).is_none());
        }

        let mut wrong_run = channel();
        send(&wrong_run, &line("run-2", failed_case("target")));
        assert!(wrong_run.read(pid, birth), "{link:?}");
        let mut wrong_target = channel();
        send(&wrong_target, &line("run-1", failed_case("other")));
        assert!(wrong_target.read(pid, birth), "{link:?}");
        let mut malformed = channel();
        send(&malformed, b"{bad json");
        assert!(malformed.read(pid, birth), "{link:?}");
        let mut too_big = channel();
        send(&too_big, &vec![b'a'; LINE_LIMIT + 1]);
        assert!(too_big.read(pid, birth), "{link:?}");
        assert!(first(&stream).is_none(), "{link:?}");
        assert_eq!(done(&stream), 0, "{link:?}");

        let mut valid = channel();
        send(&valid, &line("run-1", failed_case("target")));
        assert!(valid.read(pid, birth), "{link:?}");
        assert_eq!(first(&stream).as_deref(), Some("case"), "{link:?}");
        assert_eq!(done(&stream), 1, "{link:?}");
    }
}

#[test]
fn a_worker_streams_many_lines_and_the_foreground_takes_each_whole() {
    for &link in Link::every() {
        let stream = planned();
        let (pid, birth) = me();
        let mut channel = channel_on(link, &stream, None);
        let mut client = Client::open(channel.address(), "run-1", None).unwrap();
        // More than a socket holds, so the worker keeps the rest until the foreground reads.
        let worker = std::thread::spawn(move || {
            client.send(Seen::Start {
                target: "target".into(),
                part: None,
            });
            for _ in 0..500 {
                client.send(failed_case("target"));
            }
            client.send(Seen::End {
                target: "target".into(),
                status: super::super::seen::Ended::Failed,
            });
        });
        while !channel.read(pid, birth) {}
        worker.join().unwrap();
        assert_eq!(
            done(&stream),
            500,
            "{link:?}: every case arrived, none twice"
        );
        assert_eq!(first(&stream).as_deref(), Some("case"), "{link:?}");
    }
}

/// A leaf's case failure stops the run's other leaves only through its own coordinator's
/// channel: another leaf's channel never acts on it.
#[test]
fn a_fail_fast_forward_acts_only_on_the_leafs_own_stream() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for &link in Link::every() {
        let (pid, birth) = me();
        let failed = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let leaf = |i: usize| {
            let failed = &failed[i];
            Channel::local(
                link,
                "run-1",
                vec!["target".into()],
                Some(format!("p{i}")),
                |_| {},
                move || {
                    failed.fetch_add(1, Ordering::SeqCst);
                },
            )
            .unwrap()
        };
        let (mut first_leaf, mut second_leaf) = (leaf(0), leaf(1));
        let mut client = Client::open(first_leaf.address(), "run-1", Some("p0")).unwrap();
        let worker = std::thread::spawn(move || client.case_failed());
        while !first_leaf.read(pid, birth) {}
        worker.join().unwrap().unwrap();
        assert!(!second_leaf.read(pid, birth), "{link:?}");
        assert_eq!(failed[0].load(Ordering::SeqCst), 1, "{link:?}");
        assert_eq!(failed[1].load(Ordering::SeqCst), 0, "{link:?}");
    }
}

/// A worker tells of its target's end just before it ends itself, so no look comes after that.
#[test]
fn what_a_worker_sent_after_the_last_look_is_read_once_it_ended() {
    for &link in Link::every() {
        let stream = planned();
        let (pid, birth) = me();
        let mut channel = channel_on(link, &stream, None);
        let mut client = Client::open(channel.address(), "run-1", None).unwrap();
        channel.follow(|look| {
            client.send(start("target", None));
            look(pid, birth);
            assert_eq!(state(&stream), State::Building, "{link:?}");
            client.send(Seen::End {
                target: "target".into(),
                status: super::super::seen::Ended::Passed,
            });
            drop(client);
        });
        assert_eq!(state(&stream), State::Passed, "{link:?}");
    }
}

/// What the presentation says of the first target.
fn state(stream: &Stream) -> State {
    let state = stream.live.state.lock().unwrap();
    let model = state.progress.model().expect("a planned run");
    model.snapshot(std::time::Instant::now()).targets[0].state
}

fn started(stream: &Stream) -> bool {
    let state = stream.live.state.lock().unwrap();
    state.progress.model().expect("a planned run").started()
}

fn start(target: &str, part: Option<&str>) -> Seen {
    Seen::Start {
        target: target.into(),
        part: part.map(Into::into),
    }
}

fn around(target: &str, part: Option<&str>) -> Seen {
    Seen::Around {
        target: target.into(),
        part: part.map(Into::into),
    }
}

/// One observation of run `run-1` from a job for `part`.
fn from_job(part: Option<&str>, seen: Seen) -> Vec<u8> {
    let mut line = serde_json::to_vec(&Observation {
        version: VERSION,
        run: "run-1".into(),
        part: part.map(Into::into),
        seen: Some(seen),
        case_failed: false,
        leaf: None,
    })
    .unwrap();
    line.push(b'\n');
    line
}

#[test]
fn a_worker_cannot_move_a_target_or_part_its_job_does_not_run() {
    for &link in Link::every() {
        cannot_move_foreign_work(link);
    }
}

fn cannot_move_foreign_work(link: Link) {
    let stream = planned();
    let (pid, birth) = me();
    let job = |part: Option<&str>| channel_on(link, &stream, part);
    let refused = [
        (None, from_job(None, start("other", None))),
        (None, from_job(None, around("other", None))),
        (None, from_job(Some("p1"), start("target", Some("p1")))),
        (Some("p1"), from_job(None, start("target", Some("p1")))),
        (
            Some("p1"),
            from_job(Some("p1"), start("target", Some("p2"))),
        ),
        (
            Some("p1"),
            from_job(Some("p1"), around("target", Some("p2"))),
        ),
        (
            Some("p1"),
            from_job(Some("p1"), case_in("target", Some("p2"))),
        ),
    ];
    for (part, line) in refused {
        let mut channel = job(part);
        send_raw(&channel, &line);
        assert!(channel.read(pid, birth));
    }
    assert!(!started(&stream), "no refused line started a target");
    assert_eq!(done(&stream), 0, "no refused line counted a case");

    let mut own = job(Some("p1"));
    let mut lines = from_job(Some("p1"), start("target", Some("p1")));
    lines.extend(from_job(Some("p1"), case_in("target", Some("p1"))));
    send_raw(&own, &lines);
    assert!(own.read(pid, birth));
    assert!(started(&stream));
    assert_eq!(done(&stream), 1);
}

fn send_raw(channel: &Channel, bytes: &[u8]) {
    write_raw(channel.address(), bytes).unwrap();
}

fn send(channel: &Channel, bytes: &[u8]) {
    let mut line = bytes.to_vec();
    line.push(b'\n');
    send_raw(channel, &line);
}

/// A gate's worker finds the units of its own rungs as it goes. It may tell of one once it named it,
/// and a run's worker names none.
#[test]
fn only_a_gates_worker_names_units_and_each_before_it_tells_of_it() {
    let lint = |name: &str| Seen::Unit {
        rung: "lint".into(),
        name: name.into(),
    };
    let line = |seen| serde_json::to_vec(&notice("run-1", seen)).unwrap();
    let (pid, birth) = me();
    for &link in Link::every() {
        let stream = planned();
        let shown = || {
            let state = stream.live.state.lock().unwrap();
            let model = state.progress.model().expect("a planned run");
            let targets = model.snapshot(std::time::Instant::now()).targets;
            let of = |t: crate::runview::model::TargetSnapshot| (t.name, t.state);
            targets.into_iter().skip(2).map(of).collect::<Vec<_>>()
        };
        let mut unnamed = channel_on(link, &stream, None).with_units();
        send(&unnamed, &line(start("clippy", None)));
        assert!(unnamed.read(pid, birth), "{link:?}");
        let mut of_run = channel_on(link, &stream, None);
        send(&of_run, &line(lint("clippy")));
        assert!(of_run.read(pid, birth), "{link:?}");
        assert!(shown().is_empty(), "{link:?}");

        let mut channel = channel_on(link, &stream, None).with_units();
        let text = [line(lint("clippy")), line(start("clippy", None))].join(&b'\n');
        send(&channel, &text);
        channel.read(pid, birth);
        let running = [("lint clippy".to_owned(), State::Running)];
        assert_eq!(shown(), running, "{link:?}");
        assert_eq!(done(&stream), 0, "a unit is no target");
    }
}

#[test]
fn a_peaks_only_coordinator_sends_no_test_events() {
    for &link in Link::every() {
        let seen = Arc::new(Mutex::new(0));
        let count = seen.clone();
        let peaks = Arc::new(Mutex::new(Vec::new()));
        let samples = peaks.clone();
        let mut channel = Channel::local(
            link,
            "run-1",
            vec!["target".into()],
            None,
            move |_| *lock(&count) += 1,
            || {},
        )
        .unwrap()
        .with_peaks(move |leaf| lock(&samples).push(leaf.peak));
        let mut client = Client::coordinator(channel.address(), "run-1", true).unwrap();
        client.send(start("target", None));
        client.send(failed_case("target"));
        client.observation(
            None,
            Some(Leaf {
                run: fastgate_base::RunId::new("leaf").unwrap(),
                target: "target".into(),
                peak: Some(4096),
                worker: None,
            }),
        );
        drop(client);
        let (pid, birth) = me();
        while !channel.read(pid, birth) {}
        assert_eq!(*lock(&peaks), [Some(4096)]);
        assert_eq!(*lock(&seen), 0);
    }
}
