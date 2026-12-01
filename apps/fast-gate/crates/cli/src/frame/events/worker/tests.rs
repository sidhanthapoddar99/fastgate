use super::*;
use crate::frame::events::{Mode, Stream};

fn notice(run: &str) -> Observation {
    Observation {
        version: 1,
        run: run.into(),
        part: None,
        failure: Failure {
            target: "target".into(),
            case: "case".into(),
            status: fast_gate_run::CaseStatus::Failed,
            why: None,
            duration_ms: None,
            location: None,
            cause: vec!["a reported failure".into()],
            cause_cut: false,
            same_cause: Vec::new(),
            same_cause_count: 0,
            rerun: "fast-gate run target".into(),
            log: "target.log".into(),
        },
    }
}

#[test]
fn foreign_peers_and_unowned_frames_never_reach_the_presentation() {
    let stream = Stream::start(Mode::Text, 0);
    let (pid, birth) = fast_gate_queue::machine::procs::this_process().unwrap();
    let channel =
        || Channel::new(Some(&stream.live), "run-1", vec!["target".into()], None).unwrap();
    let mut foreign = channel();
    send(&foreign, &serde_json::to_vec(&notice("run-1")).unwrap());
    assert!(!foreign.read(pid.wrapping_add(1), birth));
    assert!(stream.live.state.lock().unwrap().first.is_none());

    let mut wrong_run = channel();
    send(&wrong_run, &serde_json::to_vec(&notice("run-2")).unwrap());
    assert!(wrong_run.read(pid, birth));
    assert!(stream.live.state.lock().unwrap().first.is_none());

    let mut malformed = channel();
    send(&malformed, b"{bad json");
    assert!(malformed.read(pid, birth));
    assert!(stream.live.state.lock().unwrap().first.is_none());

    let mut too_big = channel();
    send(&too_big, &vec![b'a'; FRAME_LIMIT + 1]);
    assert!(too_big.read(pid, birth));
    assert!(stream.live.state.lock().unwrap().first.is_none());

    let mut valid = channel();
    send(&valid, &serde_json::to_vec(&notice("run-1")).unwrap());
    assert!(valid.read(pid, birth));
    assert_eq!(
        stream
            .live
            .state
            .lock()
            .unwrap()
            .first
            .as_ref()
            .unwrap()
            .case,
        "case"
    );
}

fn send(channel: &Channel, bytes: &[u8]) {
    let mut client = Client::open(channel.address()).unwrap();
    client.0.write_all(bytes).unwrap();
    client.0.write_all(b"\n").unwrap();
}
