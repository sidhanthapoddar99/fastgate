use super::*;
use crate::wire::fake_server::{Door, FakeServer};

const PASSWORD: &str = "s3cret";

/// What a server says that listens on the loopback address alone and has no open rule.
const CLOSED: [&str; 3] = ["127.0.0.1", "/var/run/postgresql", "0"];

/// A server at `address` whose `door` meets each client and which says `ways` of its ways in.
fn server_at(
    listener: TcpListener,
    door: impl Fn(usize) -> Door + Send + 'static,
    ways: [&'static str; 3],
) -> FakeServer {
    let row = move |sql: &str| {
        assert_eq!(sql, WAYS_IN);
        vec![ways.map(|way| Some(way.to_owned())).to_vec()]
    };
    FakeServer::start_at(listener, PASSWORD, door, row, |_| {})
}

fn server(door: impl Fn(usize) -> Door + Send + 'static, ways: [&'static str; 3]) -> FakeServer {
    server_at(TcpListener::bind("127.0.0.1:0").unwrap(), door, ways)
}

/// Why the server is unfit.
fn unfit(said: Proof) -> String {
    match said {
        Proof::Unfit(why) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_server_is_proved_only_when_its_password_alone_opens_it() {
    let good = server(|_| Door::Locked, CLOSED);
    assert_eq!(proof(good.port, PASSWORD), Proof::Proved);
    assert_eq!(good.accepted(), 2, "one with the password and one without");

    // The official image as it is: its rule trusts the loopback address.
    let trusting = server(|_| Door::Open, CLOSED);
    let why = unfit(proof(trusting.port, PASSWORD));
    assert!(why.contains("let us in without a password"), "{why}");

    let another = server(|_| Door::Locked, CLOSED);
    let why = unfit(proof(another.port, "another"));
    assert!(why.contains("28P01"), "{why}");

    let second = |client| match client {
        1 => Door::Locked,
        _ => Door::Open,
    };
    let lax = server(second, CLOSED);
    let why = unfit(proof(lax.port, PASSWORD));
    assert!(why.contains("did not refuse"), "{why}");

    let gone = |client| match client {
        1 => Door::Locked,
        _ => Door::Shut,
    };
    let why = unfit(proof(server(gone, CLOSED).port, PASSWORD));
    assert!(
        why.contains("did not refuse"),
        "no answer is no refusal: {why}"
    );
}

#[test]
fn a_server_that_is_not_up_says_nothing_yet() {
    let silent = |port| matches!(proof(port, PASSWORD), Proof::Silent(_));
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    assert!(silent(port.unwrap().port()), "nothing listens");
    assert!(silent(server(|_| Door::Starting, CLOSED).port), "it starts");
    assert!(silent(server(|_| Door::Shut, CLOSED).port), "it hangs up");
}

#[test]
fn a_way_in_beside_the_password_makes_a_server_unfit() {
    for (ways, word) in [
        (["*", "/run", "0"], "`*`"),
        (["127.0.0.1,::1", "/run", "0"], "::1"),
        (["", "/run", "0"], "listens on"),
        (["127.0.0.1", "/run,@open", "0"], "@open"),
        (["127.0.0.1", "/run", "1"], "1 of its rules"),
    ] {
        let why = unfit(proof(server(|_| Door::Locked, ways).port, PASSWORD));
        assert!(why.contains(word), "{ways:?}: {why}");
    }
    assert!(open_way(&[]).is_some(), "no answer");
    assert!(open_way(&[vec![Some("127.0.0.1".into()), None, None]]).is_some());
}

/// Two listeners on one port, at 127.0.0.1 and at ::1. `None` on a machine without the second.
fn both_loopbacks() -> Option<(TcpListener, TcpListener)> {
    loop {
        let four = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = four.local_addr().unwrap().port();
        match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            Ok(six) => return Some((four, six)),
            Err(e) if e.kind() == ErrorKind::AddrInUse => {}
            Err(e) => {
                eprintln!("this machine has no [::1]: {e}");
                return None;
            }
        }
    }
}

#[test]
fn whatever_listens_at_the_other_loopback_address_has_to_prove_itself_too() {
    let on_six = |door: fn(usize) -> Door| {
        let (four, six) = both_loopbacks()?;
        let four = server_at(four, |_| Door::Locked, CLOSED);
        let _six = server_at(six, door, CLOSED);
        Some(proof(four.port, PASSWORD))
    };
    let Some(same) = on_six(|_| Door::Locked) else {
        return;
    };
    assert_eq!(same, Proof::Proved, "the same server on both");
    for (door, word) in [
        ((|_| Door::Open) as fn(usize) -> Door, "without a password"),
        (|_| Door::Shut, "another program's"),
        (|_| Door::Starting, "another program's"),
    ] {
        let why = unfit(on_six(door).unwrap());
        assert!(why.contains(word), "{why}");
    }
}

#[test]
fn a_port_that_a_program_holds_or_a_shard_beside_will_take_is_not_free() {
    // Another program can take a port as soon as it is given back, so one port
    // that is free again is enough.
    let given_back = (0..20).find_map(|_| {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!is_free(port, &[]));
        drop(held);
        is_free(port, &[]).then_some(port)
    });
    let port = given_back.expect("a port that was given back is free");
    let starting = Shard {
        container: "beside".into(),
        container_id: "beside".into(),
        port,
    };
    assert!(!is_free(port, &[starting]));
}
