//! What making a copy leaves behind on the server, on a stand-in for it.

use super::*;
use crate::wire::fake_server::FakeServer;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

const PASSWORD: &str = "fake-password";

fn at(port: u16, database: &str) -> Target {
    Target {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        password: Some(PASSWORD.into()),
        database: database.into(),
        timeout: Duration::from_secs(60),
        until: None,
    }
}

/// Every page of the template would go through the server's log otherwise, for each case.
#[test]
fn a_copy_takes_the_files_of_its_template() {
    let (heard, sent) = mpsc::channel();
    let server = FakeServer::start(PASSWORD, move |sql| {
        let _ = heard.send(sql.to_owned());
        Vec::new()
    });
    let mut mgmt = Conn::connect(&at(server.port, "management")).expect("signs in");
    let made = create_with_options(
        &mut mgmt,
        &|database| at(server.port, database),
        "template",
        &["app".into()],
        &plan("run", 1).expect("a plan"),
        Options::default(),
        &mut CopyTimings::default(),
    );
    assert_eq!(made.expect("a copy"), Created::Made);
    let sent: Vec<String> = sent.try_iter().collect();
    let creates = |sql: &&String| sql.contains("CREATE DATABASE");
    let create = sent.iter().find(creates).expect("a create");
    assert!(
        create.contains(" TEMPLATE \"template\" STRATEGY FILE_COPY "),
        "{create}"
    );
}

/// A case may open every connection its copy allows as soon as it has the copy, and the server
/// counts the one that prepared it among them, so the copy is not handed out before that one ended.
#[test]
fn a_new_copy_waits_until_the_connection_inside_it_has_ended() {
    let management = FakeServer::start(PASSWORD, |_| Vec::new());
    let (told, goodbye) = mpsc::channel();
    let (let_go, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let inside = FakeServer::start_with_goodbye(
        PASSWORD,
        |_| Vec::new(),
        move |_| {
            let _ = told.send(());
            let _ = held.lock().expect("the gate").recv();
        },
    );
    let (sent, made) = mpsc::channel();
    let port = inside.port;
    std::thread::spawn(move || {
        let mut mgmt = Conn::connect(&at(management.port, "management")).expect("signs in");
        let planned = plan("run", 1).expect("a plan");
        let created = create_with_options(
            &mut mgmt,
            &|database| at(port, database),
            "template",
            &["app".into()],
            &planned,
            Options::default(),
            &mut CopyTimings::default(),
        );
        sent.send(created.expect("a copy")).expect("the test waits");
    });
    goodbye
        .recv_timeout(Duration::from_secs(30))
        .expect("the connection inside the copy says goodbye");
    let early = made.recv_timeout(Duration::from_millis(300));
    assert!(early.is_err(), "the copy was handed out before the end");
    let_go.send(()).expect("the server waits");
    let created = made.recv_timeout(Duration::from_secs(30));
    assert_eq!(created, Ok(Created::Made));
}
