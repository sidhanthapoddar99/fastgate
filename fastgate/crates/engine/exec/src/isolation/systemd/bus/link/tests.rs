use super::*;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

fn message(client: &mut UnixStream) -> Message {
    let mut bytes = vec![0; START];
    client.read_exact(&mut bytes).expect("the start");
    let (_, length) = PrimaryHeader::parse_with_len(&bytes).expect("a header");
    bytes.resize(length, 0);
    client.read_exact(&mut bytes[START..]).expect("the rest");
    Message::from_parts(bytes, &mut Vec::new()).expect("a message")
}

fn answer(client: &mut UnixStream, request: &Message) {
    let reply = Message::method_return(&request.header());
    let reply = reply.build(&()).expect("a reply");
    client.write_all(reply.data()).expect("send the reply");
}

/// A link to a bus that greets it, and then does `then` with its connection.
fn linked(then: impl FnOnce(UnixStream) + Send + 'static) -> Link {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("bus");
    let listener = UnixListener::bind(&path).expect("listen");
    std::thread::spawn(move || {
        let (mut client, _) = listener.accept().expect("a client");
        let mut greeting = Vec::new();
        while !greeting.ends_with(b"BEGIN\r\n") {
            let mut byte = [0];
            client.read_exact(&mut byte).expect("the greeting");
            greeting.extend(byte);
        }
        client.write_all(b"OK 0\r\n").expect("accept the user");
        let hello = message(&mut client);
        answer(&mut client, &hello);
        then(client);
    });
    Link::open(&path, soon()).expect("a link")
}

fn request() -> Message {
    let request = Message::method_call("/", "Ask");
    request.build(&()).expect("a request")
}

#[test]
fn a_bus_that_never_stops_talking_does_not_hold_a_call_past_its_end() {
    let mut link = linked(|mut client| {
        let signal = Message::signal("/", "a.b", "Noise").build(&());
        let noise = signal.expect("a signal").data().repeat(500);
        while client.write_all(&noise).is_ok() {}
    });
    let began = Instant::now();
    let asked = link.call(&[request()], began + Duration::from_millis(100));
    let timed_out = |why: &io::Error| why.kind() == io::ErrorKind::TimedOut;
    assert!(
        matches!(&asked, Err(CallError::Unanswered(why)) if timed_out(why)),
        "{asked:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_reply_that_waits_past_the_end_does_not_count() {
    let mut link = linked(|mut client| {
        let asked = message(&mut client);
        answer(&mut client, &asked);
        let _ = client.read(&mut [0]);
    });
    let mut sent = link.send(&[request()], soon()).expect("sent");
    link.wait(PollFlags::IN, soon()).expect("the reply is here");
    let late = link.hear(&mut sent, Instant::now());
    assert_eq!(late.expect_err("late").kind(), io::ErrorKind::TimedOut);
}

/// One reply comes in time and one does not. A later wait hears the second one and still has the
/// first.
#[test]
fn a_later_wait_goes_on_where_the_first_one_ended() {
    let (go, wait) = std::sync::mpsc::channel();
    let mut link = linked(move |mut client| {
        let asked: Vec<_> = (0..2).map(|_| message(&mut client)).collect();
        answer(&mut client, &asked[1]);
        wait.recv().expect("the first wait ended");
        answer(&mut client, &asked[0]);
        let _ = client.read(&mut [0]);
    });
    let mut sent = link.send(&[request(), request()], soon()).expect("sent");
    while sent.replies.is_empty() {
        let end = Instant::now() + Duration::from_millis(20);
        let why = link.hear(&mut sent, end).expect_err("one reply is missing");
        assert_eq!(why.kind(), io::ErrorKind::TimedOut);
    }
    go.send(()).expect("the bus waits");
    link.hear(&mut sent, soon()).expect("both replies");
    assert_eq!(sent.replies().len(), 2);
}

#[test]
fn a_request_that_does_not_fit_before_the_end_was_never_sent() {
    let mut link = linked(|client| {
        // Reads nothing, and keeps the connection open until the test has its answer.
        std::thread::sleep(Duration::from_secs(5));
        drop(client);
    });
    let large = Message::method_call("/", "Ask").build(&vec![0_u8; 8 * 1024 * 1024]);
    let end = Instant::now() + Duration::from_millis(100);
    let asked = link.call(&[large.expect("a large request")], end);
    assert!(matches!(asked, Err(CallError::Unsent(_))), "{asked:?}");
}

#[test]
fn a_bus_that_closed_after_an_unread_message_gets_no_request() {
    let mut link = linked(|mut client| {
        let signal = Message::signal("/", "a.b", "NameAcquired").build(&());
        let signal = signal.expect("a signal");
        client.write_all(signal.data()).expect("send the signal");
    });
    // With nothing asked for, only the closed connection ends the wait.
    link.wait(PollFlags::empty(), soon()).expect("closed");
    let asked = link.call(&[request()], soon());
    assert!(matches!(asked, Err(CallError::Unsent(_))), "{asked:?}");
}

#[test]
fn a_full_queue_of_new_clients_is_waited_for_until_the_end() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("bus");
    let listener = UnixListener::bind(&path).expect("listen");
    rustix::net::listen(&listener, 0).expect("a queue for one client");
    let _first = UnixStream::connect(&path).expect("the one client");
    let address = SocketAddrUnix::new(&path).expect("an address");

    let refused = connected(&address, Instant::now() + Duration::from_millis(100));
    assert_eq!(refused.expect_err("full").kind(), io::ErrorKind::TimedOut);

    let accepting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        (listener.accept().expect("the first client"), listener)
    });
    connected(&address, soon()).expect("a place in the queue");
    drop(accepting.join());
}

#[test]
fn several_calls_go_out_together_and_each_gets_its_own_reply() {
    let mut link = linked(|mut client| {
        let asked: Vec<_> = (0..3).map(|_| message(&mut client)).collect();
        for request in asked.iter().rev() {
            answer(&mut client, request);
        }
        let _ = client.read(&mut [0]);
    });
    let requests = [request(), request(), request()];
    let replies = link.call(&requests, soon()).expect("three replies");
    let serial = |m: &Message| m.primary_header().serial_num();
    let answered: Vec<_> = replies.iter().map(|m| m.header().reply_serial()).collect();
    let asked: Vec<_> = requests.iter().map(|m| Some(serial(m))).collect();
    assert_eq!(answered, asked);
}
