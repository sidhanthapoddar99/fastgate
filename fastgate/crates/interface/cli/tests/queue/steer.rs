//! Queue admission status and cancellation.

use super::*;
use crate::common::{assert_json_exit, code, conforms, stderr, stdout};

#[test]
fn a_full_budget_makes_the_next_run_wait_and_why_says_so() {
    let s = sample();
    let mut full = fill(&s);
    let mut next = wait_one(&s, "next");
    let q = settles(&s, 1, 1, &mut [&mut full.child, &mut next.child]);
    assert_eq!(q["running"][0]["run"], "full");
    assert_eq!(q["waiting"][0]["run"], "next");
    assert_eq!(q["waiting"][0]["reason"]["kind"], "threads", "{q:#}");
    let (doc, out) = s.json(&["queue", "why", "next"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["why"][0]["state"], "waiting");
    let text = stdout(&s.run(&["queue"]));
    assert!(
        text.contains("running (1):") && text.contains("waiting (1):"),
        "{text}"
    );
    let folder = q["waiting"][0]["worktree"].as_str().expect("a worktree");
    let folder = folder.rsplit('/').next().expect("a name");
    let rows = text
        .lines()
        .filter(|l| l.contains(" full ") || l.contains(" next "));
    assert!(
        rows.clone().count() == 2 && rows.clone().all(|l| l.contains(folder)),
        "{text}"
    );
    assert_eq!(code(&s.run(&["queue", "cancel", "next"])), 0);
    assert_eq!(next.ends(), Some(3), "a cancelled waiter exits 3");
    settles(&s, 1, 0, &mut [&mut full.child]);
}

#[test]
fn cancelling_the_live_holder_frees_budget_for_a_waiter() {
    let s = sample();
    let mut full = fill(&s);
    let mut next = wait_one(&s, "next");
    let q = settles(&s, 1, 1, &mut [&mut full.child, &mut next.child]);
    let project = q["waiting"][0]["project"].as_str().expect("project ID");
    // A hold an older binary left in the previous queue generation is never read.
    let holds = s.runtime().join("fastgate/queue/v4/holds");
    std::fs::create_dir_all(&holds).expect("the previous generation's holds");
    let marker = holds.join(format!("project-{project}.json"));
    let legacy = r#"{"format":4,"at_ms":0,"by_pid":1}"#;
    std::fs::write(&marker, legacy).expect("a hold left by an older binary");
    assert!(
        !s.runtime().join("fastgate/queue/v5/holds").exists(),
        "this generation has no holds folder"
    );
    launched(&s, "full", &mut full);
    let (doc, out) = s.json(&["queue", "cancel", "full"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["cancel"][0]["state"], "running");
    assert_eq!(doc["cancel"][0]["reached"]["kind"], "scope", "{doc:#}");
    conforms(&s, &["queue", "cancel"], &doc);
    assert_eq!(
        full.ends(),
        Some(3),
        "SIGTERM ends the command; its starter cleans up and exits 3"
    );
    assert_eq!(next.ends(), Some(0));
    assert_eq!(std::fs::read_to_string(marker).unwrap(), legacy);
}

#[test]
fn a_run_id_already_in_the_queue_is_refused() {
    let s = sample();
    let _full = fill(&s);
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--run",
        "full",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&out, 2);
    assert!(stdout(&out).contains("FG8016"), "{doc}");
}

#[test]
fn listing_the_queue_creates_nothing() {
    let s = Sample::without_home();
    let home = s.home.path().join("fastgate");
    let queue = s.runtime().join("fastgate/queue");
    for args in [&["queue", "--json"][..], &["queue", "why", "--json"]] {
        let out = s.run(args);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        assert!(!home.exists(), "{args:?} made the home");
        assert!(!queue.exists(), "{args:?} made the queue");
    }
    let doc: serde_json::Value =
        serde_json::from_slice(&s.run(&["queue", "--json"]).stdout).expect("one document");
    assert_eq!(doc["queue"]["running"], serde_json::json!([]));
    let own = fastgate_queue::machine::own_threads().expect("fixture affinity");
    assert_eq!(doc["queue"]["machine"]["threads"], own);
    assert_eq!(doc["queue"]["machine"]["busy_threads"], 0.0);
    let made = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&made, 0);
    assert!(
        queue.join("v5/leases").is_dir(),
        "a run makes the queue\n{doc}"
    );
    // A live folder that went missing is an error, never an empty queue, and is not made again.
    std::fs::remove_dir(queue.join("v5/cancel")).expect("an empty folder");
    for args in [
        &["queue", "--json"][..],
        &["queue", "exec", "--edit", "--", "true"],
    ] {
        let out = s.run(args);
        assert_eq!(code(&out), 3, "{args:?}: {}", stderr(&out));
        assert!(
            !queue.join("v5/cancel").exists(),
            "{args:?} made the folder again"
        );
    }
}

#[test]
fn project_cancel_and_why_report_an_unreadable_published_ticket() {
    let s = sample();
    let mut full = fill(&s);
    let mut next = wait_one(&s, "damaged");
    let q = settles(&s, 1, 1, &mut [&mut full.child, &mut next.child]);
    let project = q["running"][0]["project"].as_str().expect("project");
    let ticket = s.runtime().join("fastgate/queue/v5/tickets/damaged.json");
    std::fs::write(ticket, "{partial").expect("damaged ticket");
    let why = s.run(&["queue", "why"]);
    assert_eq!(code(&why), 3);
    assert!(stderr(&why).contains("FG8003"));
    assert!(!stdout(&why).contains("nothing waits"));
    let cancel = s.run(&["queue", "cancel", "--project", project]);
    assert_eq!(code(&cancel), 3, "{}", stderr(&cancel));
    assert!(stderr(&cancel).contains("FG8003"), "{}", stderr(&cancel));
    let mark = s.runtime().join("fastgate/queue/v5/cancel/full.json");
    assert!(mark.is_file(), "the verified match was marked");
}

#[test]
fn queue_why_tracks_a_granted_launch_waiting_for_resources() {
    use fastgate_queue::{Probe, Queue, Store, store::Stage};
    use fastgate_schedule::{Limits, Machine, Request, Wait};
    let s = sample();
    std::fs::create_dir_all(s.runtime().join("fastgate")).unwrap();
    let store = Store::at(&s.runtime().join("fastgate/queue")).expect("private queue");
    let mut q = Queue::new(store, Limits::fixture(0));
    q.probe = Probe::Fixed(Machine::fixed(4, 8 << 30, 8 << 30));
    q.scopes = false;
    let lease = q
        .admit(Request::fixture("held", 1, 64 << 20), Wait::No, &mut |_| {})
        .expect("grant");
    let mut record = q.store.launch_record(lease.run()).unwrap().unwrap();
    let name = "held+fixture.ack";
    record.stage = Stage::Launching;
    record.ack = Some(name.into());
    let path = q.store.lease_path(lease.run()).with_extension("run");
    std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    let ack = q.store.root().join("launch").join(name);
    let boot = fastgate_queue::store::boot_id().unwrap();
    let seq = lease.record().ticket.seq;
    let receipt = format!("owner {boot} {seq} {name}\nauthorized\nready\nwaiting-memory\n");
    std::fs::write(&ack, &receipt).unwrap();
    for args in [&["queue", "why"][..], &["queue", "why", "held"]] {
        let (doc, out) = s.json(args);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        conforms(&s, &["queue", "why"], &doc);
        assert_eq!(doc["why"][0]["state"], "waiting", "{doc}");
        assert_eq!(doc["why"][0]["running"]["run"], "held", "{doc}");
        assert!(stdout(&s.run(args)).contains("held waits"));
    }
    std::fs::write(ack, format!("{receipt}authorizing\nstarted 7 12\n")).unwrap();
    assert_eq!(s.json(&["queue", "why"]).0["why"], serde_json::json!([]));
    assert_eq!(
        s.json(&["queue", "why", "held"]).0["why"][0]["state"],
        "running"
    );
}

#[test]
fn queue_why_names_the_run_and_accounts_for_the_whole_memory_wait() {
    let s = sample();
    let env = [(fastgate_queue::TEST_MACHINE_ENV, "cpu=4 memory=1GiB")];
    let args = |run| {
        [
            "queue",
            "exec",
            "--edit",
            "--run",
            run,
            "--threads",
            "1",
            "--memory",
            "768MiB",
            "--",
        ]
    };
    let hold = held::hold_script();
    let first = [&args("first")[..], &["/bin/bash", "-c", &hold]].concat();
    let mut full = Bg::held(&s, &first, &env);
    let second = [&args("next")[..], &["true"]].concat();
    let mut next = Bg::spawn(&s, &second, &env, Stdio::null(), None);
    crate::common::busy::until_beside_all(
        &mut [&mut full.child, &mut next.child],
        "a memory waiter",
        || s.queue_entries("tickets").count() == 1,
    );
    let why = ["queue", "why", "next"];
    let (doc, out) = s.json_env(&why, &env);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    conforms(&s, &["queue", "why"], &doc);
    let w = &doc["why"][0]["waiting"];
    let h = &w["memory_detail"]["holders"][0];
    assert_eq!(w["reason"]["kind"], "floor", "{doc}");
    assert_eq!(h["kind"], "run");
    assert_eq!(h["promised"], 768 << 20);
    assert_eq!(h["counted"], w["reason"]["charged"]);
    let text = stdout(&s.run_env(&why, &env));
    assert!(
        text.contains("first") && text.contains("its size is fixed") && text.contains("short."),
        "{text}"
    );
    drop(full);
    assert_eq!(next.ends(), Some(0));
}
