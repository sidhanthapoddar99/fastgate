use super::*;
use crate::this_process;

fn me() -> (u32, u64) {
    this_process().unwrap()
}

/// Polls `tail` until the stream ends, and gives every line it delivered.
fn drain_all(tail: &mut EventTail) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    for _ in 0..10_000 {
        let drained = tail.drain(me());
        lines.extend(drained.lines);
        if drained.ended {
            return lines;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the stream never ended");
}

#[test]
fn a_sinks_lines_reach_its_tail_whole_and_in_order_and_its_close_ends_the_stream() {
    for &link in Link::every() {
        let mut tail = EventTail::create(link).unwrap();
        let endpoint = tail.endpoint().clone();
        let worker = std::thread::spawn(move || {
            let mut sink = EventSink::open(&endpoint).expect("the coordinator's endpoint");
            for i in 0..500 {
                sink.send(format!("line {i}").as_bytes());
            }
            sink.deliver(b"must arrive").unwrap();
        });
        let lines = drain_all(&mut tail);
        worker.join().unwrap();
        let mut expected: Vec<Vec<u8>> = (0..500).map(|i| format!("line {i}").into()).collect();
        expected.push(b"must arrive".to_vec());
        assert_eq!(lines, expected, "{link:?}");
    }
}

#[test]
fn a_line_too_long_or_an_empty_line_ends_the_stream_after_the_lines_before_it() {
    for &link in Link::every() {
        for (bad, name) in [
            (vec![b'a'; LINE_LIMIT + 1], "too long"),
            (Vec::new(), "empty"),
        ] {
            let mut tail = EventTail::create(link).unwrap();
            let mut bytes = b"first\n".to_vec();
            bytes.extend(&bad);
            bytes.extend(b"\nnever\n");
            write_raw(tail.endpoint(), &bytes).unwrap();
            assert_eq!(
                drain_all(&mut tail),
                vec![b"first".to_vec()],
                "{link:?} {name}"
            );
            assert_eq!(
                tail.drain(me()),
                Drained {
                    lines: Vec::new(),
                    ended: true
                }
            );
        }
    }
}

#[test]
fn a_line_at_the_limit_is_dropped_by_the_sink_and_the_stream_goes_on() {
    for &link in Link::every() {
        let mut tail = EventTail::create(link).unwrap();
        let endpoint = tail.endpoint().clone();
        let worker = std::thread::spawn(move || {
            let mut sink = EventSink::open(&endpoint).unwrap();
            sink.send(&vec![b'a'; LINE_LIMIT]);
            sink.send(b"");
            sink.send(b"kept");
        });
        let lines = drain_all(&mut tail);
        worker.join().unwrap();
        assert_eq!(lines, vec![b"kept".to_vec()], "{link:?}");
    }
}

#[test]
fn each_worker_has_its_own_stream_and_never_sees_anothers() {
    for &link in Link::every() {
        let mut first = EventTail::create(link).unwrap();
        let mut second = EventTail::create(link).unwrap();
        assert_ne!(first.endpoint(), second.endpoint());
        write_raw(second.endpoint(), b"second's\n").unwrap();
        write_raw(first.endpoint(), b"first's\n").unwrap();
        assert_eq!(drain_all(&mut first), vec![b"first's".to_vec()], "{link:?}");
        assert_eq!(
            drain_all(&mut second),
            vec![b"second's".to_vec()],
            "{link:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_native_tail_takes_no_peer_but_the_worker_it_names() {
    let mut tail = EventTail::create(Link::Native).unwrap();
    write_raw(tail.endpoint(), b"foreign\n").unwrap();
    let (pid, birth) = me();
    let drained = tail.drain((pid.wrapping_add(1), birth));
    assert_eq!(drained, Drained::default());
    let drained = tail.drain((pid, birth.wrapping_add(1)));
    assert_eq!(drained, Drained::default());
}

#[cfg(target_os = "linux")]
#[test]
fn the_native_sink_opens_only_on_the_coordinator_it_names() {
    let tail = EventTail::create(Link::Native).unwrap();
    let Endpoint::Socket { name, coordinator } = tail.endpoint().clone() else {
        panic!("a native endpoint");
    };
    let foreign = Endpoint::Socket {
        name,
        coordinator: coordinator.wrapping_add(1),
    };
    assert!(EventSink::open(&foreign).is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn the_native_endpoint_keeps_its_wire_shape() {
    let tail = EventTail::create(Link::Native).unwrap();
    let Endpoint::Socket { name, coordinator } = tail.endpoint() else {
        panic!("a native endpoint");
    };
    assert!(name.starts_with("fastgate-event-"));
    let json = serde_json::to_string(tail.endpoint()).unwrap();
    assert_eq!(
        json,
        format!(r#"{{"name":"{name}","coordinator":{coordinator}}}"#)
    );
    let back: Endpoint = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, tail.endpoint());
}

#[cfg(target_os = "linux")]
#[test]
fn the_native_sink_holds_a_buffered_event_until_the_coordinator_accepts() {
    use std::io::Read;
    let mut tail = EventTail::create(Link::Native).unwrap();
    let Some(mut sink) = EventSink::open(tail.endpoint()) else {
        panic!("the coordinator's endpoint");
    };
    sink.send(b"event");
    let Sink::Socket(socket) = &sink.inner else {
        panic!("a native sink");
    };
    assert_eq!(socket.pending(), 0, "the socket already has the event");
    let mut probe = [0];
    assert_eq!(
        socket.stream().read(&mut probe).unwrap_err().kind(),
        io::ErrorKind::WouldBlock,
        "no acknowledgement before the coordinator accepts",
    );
    assert_eq!(tail.drain(me()).lines, vec![b"event".to_vec()]);
    assert_eq!(socket.stream().read(&mut probe).unwrap(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn a_finishing_native_sink_keeps_its_connection_open_until_the_coordinator_accepts() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use std::io::Read;
    use std::net::Shutdown;

    let tail = EventTail::create(Link::Native).unwrap();
    let mut sink = EventSink::open(tail.endpoint()).unwrap();
    sink.send(b"event");
    let mut peer = socket::accept_raw(&tail);
    peer.set_read_timeout(Some(FLUSH_WAIT)).unwrap();
    let worker = std::thread::spawn(move || drop(sink));

    let mut buffered = Vec::new();
    peer.read_to_end(&mut buffered).unwrap();
    assert_eq!(buffered, b"event\n");
    let mut sockets = [PollFd::new(&peer, PollFlags::HUP)];
    poll(&mut sockets, Some(&Timespec::default())).unwrap();
    assert!(!sockets[0].revents().contains(PollFlags::HUP));
    peer.shutdown(Shutdown::Write).unwrap();
    worker.join().unwrap();
}

#[cfg(unix)]
#[test]
fn the_portable_stream_lives_in_a_private_folder_the_tail_removes() {
    use std::os::unix::fs::PermissionsExt;
    let tail = EventTail::create(Link::Portable).unwrap();
    let events = match tail.endpoint() {
        Endpoint::File { events } => events.clone(),
        #[cfg(target_os = "linux")]
        Endpoint::Socket { .. } => panic!("a portable endpoint"),
    };
    let folder = events.parent().unwrap().to_owned();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder), 0o700);
    assert_eq!(mode(&events), 0o600);
    drop(tail);
    assert!(!folder.exists());
    assert!(
        EventSink::open(&Endpoint::File { events }).is_none(),
        "a sink never creates the file"
    );
}

#[test]
fn a_poll_takes_every_whole_line_and_keeps_the_unfinished_tail_for_the_next() {
    let mut bytes = b"a\nbb\nccc".to_vec();
    let (lines, ended) = split_lines(&mut bytes);
    assert_eq!(lines, vec![b"a".to_vec(), b"bb".to_vec()]);
    assert!(!ended);
    assert_eq!(bytes, b"ccc");
    bytes.extend(b"\n\nnever\n");
    assert_eq!(split_lines(&mut bytes), (vec![b"ccc".to_vec()], true));
}

/// A worker that ends with more events than its socket holds writes the rest while its tail
/// reads. The polls here are as far apart as a coordinator's wait loop, and the backlog is many
/// times the socket's size, so a tail that took one socket's worth per poll would need far more.
#[cfg(target_os = "linux")]
#[test]
fn a_finishing_native_sink_hands_its_whole_backlog_over_in_a_poll_or_two() {
    let mut tail = EventTail::create(Link::Native).unwrap();
    assert_eq!(tail.drain(me()), Drained::default(), "no peer yet");
    let endpoint = tail.endpoint().clone();
    let (finishing, told) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut sink = EventSink::open(&endpoint).unwrap();
        for i in 0..30_000 {
            sink.send(format!("{i:0>99}").as_bytes());
        }
        finishing.send(()).unwrap();
    });
    told.recv().unwrap();
    let mut lines = Vec::new();
    let mut polls = 0;
    while polls < 50 {
        polls += 1;
        let drained = tail.drain(me());
        lines.extend(drained.lines);
        if drained.ended {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    worker.join().unwrap();
    assert_eq!(lines.len(), 30_000);
    assert!(polls <= 3, "{polls} polls");
}
