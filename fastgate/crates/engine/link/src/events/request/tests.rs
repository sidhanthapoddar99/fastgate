use super::*;
use crate::this_process;
use std::thread;

const WAIT: Duration = Duration::from_secs(10);

/// What this process gets once it asked on `link` and `answers` had its request.
fn asked(link: Link, answers: impl FnOnce(Listener, Reply)) -> io::Result<Vec<u8>> {
    let (listener, endpoint) = Listener::new(link).unwrap();
    let worker = thread::spawn(move || receive(&endpoint, WAIT));
    let (pid, birth) = this_process().unwrap();
    let reply = (0..10_000).find_map(|_| {
        thread::sleep(Duration::from_millis(1));
        listener.accept(pid, birth)
    });
    answers(listener, reply.expect("the worker's request"));
    worker.join().unwrap()
}

/// A coordinator drops its listener as soon as it has the request, and serves it on its own time.
#[test]
fn a_worker_gets_its_whole_answer_after_the_listener_is_gone() {
    let long = vec![b'\n'; 200_000];
    for &link in Link::every() {
        for answer in [&b"{\"a\":1}"[..], &long] {
            let got = asked(link, |listener, reply| {
                drop(listener);
                reply.send(answer).unwrap();
            });
            assert!(got.unwrap() == answer, "{link:?}");
        }
    }
}

#[test]
fn a_reply_that_is_never_sent_ends_the_wait_with_nothing() {
    for &link in Link::every() {
        let got = asked(link, |_, reply| drop(reply));
        assert_eq!(got.unwrap(), b"", "{link:?}");
    }
}

#[test]
fn a_request_that_nobody_takes_ends_at_its_limit() {
    for &link in Link::every() {
        let (_listener, endpoint) = Listener::new(link).unwrap();
        let got = receive(&endpoint, Duration::from_millis(20));
        assert!(got.is_err(), "{link:?}");
    }
}

/// The number alone may have passed to another process, so the birth must fit too.
#[test]
fn only_the_worker_that_the_coordinator_started_is_answered() {
    let (pid, birth) = this_process().unwrap();
    for &link in Link::every() {
        for other in [(pid.wrapping_add(1), birth), (pid, birth.wrapping_add(1))] {
            let (listener, endpoint) = Listener::new(link).unwrap();
            let worker = thread::spawn(move || receive(&endpoint, Duration::from_millis(50)));
            for _ in 0..50 {
                assert!(listener.accept(other.0, other.1).is_none(), "{link:?}");
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(worker.join().unwrap().unwrap_or_default(), b"");
        }
    }
}

/// Whoever has the number and the birth of a process that ended gets nothing in its name.
#[test]
fn a_portable_request_in_the_name_of_no_live_process_is_refused() {
    let (pid, birth) = this_process().unwrap();
    let gone = birth.wrapping_add(1);
    let (listener, endpoint) = Listener::new(Link::Portable).unwrap();
    let request = match &endpoint {
        Endpoint::File { events } => events.clone(),
        #[cfg(target_os = "linux")]
        Endpoint::Socket { .. } => panic!("a portable endpoint"),
    };
    std::fs::write(&request, format!("{pid} {gone}\n{pid} {birth}")).unwrap();
    assert!(listener.accept(pid, gone).is_none(), "it no longer runs");
    assert!(listener.accept(pid, birth).is_none(), "the line has no end");
    std::fs::write(&request, format!("{pid} {gone}\n{pid} {birth}\n")).unwrap();
    let reply = listener.accept(pid, birth).expect("its own name");
    let folder = request.parent().unwrap().to_owned();
    drop(listener);
    assert!(folder.exists(), "the answer still goes there");
    reply.send(b"answer").unwrap();
    assert!(!folder.exists());
}
