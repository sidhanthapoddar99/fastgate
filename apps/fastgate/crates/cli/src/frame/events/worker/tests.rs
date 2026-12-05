use super::*;
use crate::frame::events::seen::{CaseSeen, Outcome};
use crate::frame::events::{Mode, Plan, Stream};
use crate::runview::failures::Failure;
use crate::runview::model::Planned;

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
    }
}

fn planned() -> Stream {
    let stream = Stream::start(Mode::Agent, 0);
    let plan = |name: &str| Planned {
        name: name.into(),
        median: None,
        cases: None,
    };
    stream.live.plan(Plan {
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

#[test]
fn foreign_peers_and_unowned_frames_never_reach_the_presentation() {
    let stream = planned();
    let (pid, birth) = fastgate_queue::machine::procs::this_process().unwrap();
    let channel =
        || Channel::new(Some(&stream.live), "run-1", vec!["target".into()], None).unwrap();
    let line = |run: &str, seen| serde_json::to_vec(&notice(run, seen)).unwrap();

    let mut foreign = channel();
    send(&foreign, &line("run-1", failed_case("target")));
    assert!(!foreign.read(pid.wrapping_add(1), birth));
    assert!(first(&stream).is_none());

    let mut wrong_run = channel();
    send(&wrong_run, &line("run-2", failed_case("target")));
    assert!(wrong_run.read(pid, birth));
    let mut wrong_target = channel();
    send(&wrong_target, &line("run-1", failed_case("other")));
    assert!(wrong_target.read(pid, birth));
    let mut malformed = channel();
    send(&malformed, b"{bad json");
    assert!(malformed.read(pid, birth));
    let mut too_big = channel();
    send(&too_big, &vec![b'a'; FRAME_LIMIT + 1]);
    assert!(too_big.read(pid, birth));
    assert!(first(&stream).is_none());
    assert_eq!(done(&stream), 0);

    let mut valid = channel();
    send(&valid, &line("run-1", failed_case("target")));
    assert!(valid.read(pid, birth));
    assert_eq!(first(&stream).as_deref(), Some("case"));
    assert_eq!(done(&stream), 1);
}

#[test]
fn the_foreground_acknowledges_a_verified_peer_with_buffered_events() {
    let stream = planned();
    let (pid, birth) = fastgate_queue::machine::procs::this_process().unwrap();
    let mut channel =
        Channel::new(Some(&stream.live), "run-1", vec!["target".into()], None).unwrap();
    let mut client = Client::open(channel.address(), "run-1", None).unwrap();
    client.send(failed_case("target"));
    let mut probe = [0];
    assert_eq!(
        client.stream.read(&mut probe).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    assert!(!channel.read(pid, birth));
    assert_eq!(done(&stream), 1);
    assert_eq!(client.stream.read(&mut probe).unwrap(), 0);
}

#[test]
fn a_finishing_worker_keeps_its_connection_open_until_the_foreground_accepts() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stream = planned();
    let channel = Channel::new(Some(&stream.live), "run-1", vec!["target".into()], None).unwrap();
    let mut client = Client::open(channel.address(), "run-1", None).unwrap();
    client.send(failed_case("target"));
    assert!(
        client.pending.is_empty(),
        "the socket already has the event"
    );
    let (mut peer, _) = channel.listener.accept().unwrap();
    peer.set_read_timeout(Some(FLUSH_WAIT)).unwrap();
    let worker = std::thread::spawn(move || drop(client));

    let mut buffered = Vec::new();
    peer.read_to_end(&mut buffered).unwrap();
    assert!(!buffered.is_empty());
    let mut sockets = [PollFd::new(&peer, PollFlags::HUP)];
    poll(&mut sockets, Some(&Timespec::default())).unwrap();
    assert!(!sockets[0].revents().contains(PollFlags::HUP));
    peer.shutdown(Shutdown::Write).unwrap();
    worker.join().unwrap();
}

#[test]
fn a_worker_streams_many_lines_and_the_foreground_takes_each_whole() {
    let stream = planned();
    let (pid, birth) = fastgate_queue::machine::procs::this_process().unwrap();
    let mut channel =
        Channel::new(Some(&stream.live), "run-1", vec!["target".into()], None).unwrap();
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
    assert_eq!(done(&stream), 500, "every case arrived, none twice");
    assert_eq!(first(&stream).as_deref(), Some("case"));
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
    })
    .unwrap();
    line.push(b'\n');
    line
}

#[test]
fn a_worker_cannot_move_a_target_or_part_its_job_does_not_run() {
    let stream = planned();
    let (pid, birth) = fastgate_queue::machine::procs::this_process().unwrap();
    let job = |part: Option<&str>| {
        let targets = vec!["target".into()];
        Channel::new(Some(&stream.live), "run-1", targets, part.map(Into::into)).unwrap()
    };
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
    let mut peer = UnixStream::connect_addr(&channel.address().socket().unwrap()).unwrap();
    peer.write_all(bytes).unwrap();
    // A parallel fixture can fork before this peer's descriptor is closed.
    peer.shutdown(Shutdown::Write).unwrap();
}

fn send(channel: &Channel, bytes: &[u8]) {
    let mut line = bytes.to_vec();
    line.push(b'\n');
    send_raw(channel, &line);
}
