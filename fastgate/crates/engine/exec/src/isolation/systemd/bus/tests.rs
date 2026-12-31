use super::*;
use crate::rerun;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use zbus::ObjectPath;

const MODE: &str = "FG_TEST_BUS_CALLS";

/// Runs [`child`] in `mode` against a manager with `rules`.
fn against(rules: Vec<Rule>, mode: &str) -> FakeSystemd {
    let bus = FakeSystemd::start(rules).expect("fake bus");
    let output = bus
        .point(&mut rerun::again(module_path!(), "child"))
        .env(MODE, mode)
        .output()
        .expect("make the calls in a process of their own");
    rerun::passed(&output, mode);
    bus
}

fn shown() -> Vec<(&'static str, Value)> {
    vec![
        ("LoadState", Value::Text("loaded".into())),
        ("ControlGroupId", Value::Number(42)),
        ("InvocationID", Value::Invocation(String::new())),
    ]
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

fn reset(end: Instant) -> Result<(), CallError> {
    let method = Method {
        object: "/org/freedesktop/systemd1/unit/a_2eslice",
        interface: UNIT,
        name: "ResetFailed",
    };
    call(method, &(), end).map(drop)
}

const READ: &str = "LoadState=loaded\nControlGroupId=42\nInvocationID=\n";

fn read() -> Result<String, String> {
    let names = ["LoadState", "ControlGroupId", "InvocationID", "Unknown"];
    properties("a.slice", &names, soon())
}

#[test]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    match mode.as_str() {
        "once" => assert_eq!(read().as_deref(), Ok(READ)),
        "restarted" => {
            let want = READ.replace("ID=\n", &format!("ID={}\n", "b".repeat(32)));
            assert_eq!(read().as_deref(), Ok(want.as_str()));
        }
        "kept" => reads_without_threads(),
        "closed" => a_lost_call_then_a_read(),
        "gone" => a_read_after_the_bus_went_away(),
        "silent" => a_silent_call_then_a_read(),
        "refused" => a_refused_then_an_expired_call(),
        "missing" => a_call_without_a_bus(),
        "held" => a_read_then_two_questions(),
        "idle" => super::super::cache_save::schedule_idle(
            Duration::from_secs(4 * 3600),
            std::path::Path::new("/my home"),
            Vec::new(),
        )
        .expect("timer submitted"),
        _ => panic!("unknown mode {mode}"),
    }
}

fn reads_without_threads() {
    for _ in 0..3 {
        assert_eq!(read().as_deref(), Ok(READ));
    }
    // A call works, and a kept connection serves, on a machine that can start no thread.
    let none = rustix::process::Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    rustix::process::setrlimit(rustix::process::Resource::Nproc, none).expect("limit threads");
    assert!(std::thread::Builder::new().spawn(|| ()).is_err());
    idle().clear();
    for _ in 0..2 {
        assert_eq!(read().as_deref(), Ok(READ));
    }
}

fn a_lost_call_then_a_read() {
    let lost = reset(soon());
    assert!(matches!(lost, Err(CallError::Unanswered(_))), "{lost:?}");
    assert_eq!(read().as_deref(), Ok(READ), "a new connection serves it");
}

fn a_read_after_the_bus_went_away() {
    assert_eq!(read().as_deref(), Ok(READ));
    idle().first().expect("a kept connection").break_off();
    assert_eq!(read().as_deref(), Ok(READ), "a new connection serves it");
    assert_eq!(idle().len(), 1);
}

fn a_silent_call_then_a_read() {
    let began = Instant::now();
    let lost = reset(began + Duration::from_millis(100));
    assert!(matches!(lost, Err(CallError::Unanswered(_))), "{lost:?}");
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(
        read().as_deref(),
        Ok(READ),
        "a late reply answers no other call"
    );
}

fn a_refused_then_an_expired_call() {
    let refused = reset(soon());
    assert!(
        matches!(&refused, Err(CallError::Refused(why)) if why == "fixture: no"),
        "{refused:?}"
    );
    let expired = reset(Instant::now());
    assert!(matches!(expired, Err(CallError::Unsent(_))), "{expired:?}");
}

fn a_call_without_a_bus() {
    let unsent = reset(soon());
    assert!(matches!(unsent, Err(CallError::Unsent(_))), "{unsent:?}");
}

fn a_read_then_two_questions() {
    assert_eq!(read().as_deref(), Ok(READ));
    for _ in 0..4 {
        assert_eq!(holds("a.slice", soon()), Ok(false));
    }
    assert_eq!(idle().len(), 1, "a question leaves no connection behind");
    assert!(holds("b.slice", soon()).is_err(), "another unit's refusal");
}

fn answers() -> Rule {
    Rule::reads().answer(Answer::Properties(shown()))
}

/// What [`read`] asks for, in order: only the values it names, each from the interface that has it,
/// and the activation before and after the others.
const READS: [(&str, &str); 5] = [
    ("org.freedesktop.systemd1.Unit", "InvocationID"),
    ("org.freedesktop.systemd1.Unit", "LoadState"),
    ("org.freedesktop.systemd1.Slice", "ControlGroupId"),
    ("org.freedesktop.systemd1.Slice", "Unknown"),
    ("org.freedesktop.systemd1.Unit", "InvocationID"),
];

/// The interface and property of every read that reached the manager.
fn asked(bus: &FakeSystemd) -> Vec<(String, String)> {
    let calls = bus.calls_to("Get").into_iter();
    calls
        .map(|call| (call.first.unwrap(), call.property.unwrap()))
        .collect()
}

#[test]
fn a_read_asks_only_for_the_values_it_names() {
    let bus = against(vec![answers()], "once");
    let asked = asked(&bus);
    let asked: Vec<_> = asked
        .iter()
        .map(|(i, n)| (i.as_str(), n.as_str()))
        .collect();
    assert_eq!(asked, READS);
    assert_eq!(bus.calls().len(), READS.len(), "and nothing else");
}

/// The unit starts again while the manager answers, so the first answers and the last one belong to
/// two activations.
#[test]
fn values_of_two_activations_are_never_mixed() {
    let ids = Arc::new(AtomicU32::new(0));
    let shown = Rule::reads()
        .and(|call| call.property.as_deref() != Some(INVOCATION))
        .answer(Answer::Properties(shown()));
    let id = |digit: &str| vec![(INVOCATION, Value::Invocation(digit.repeat(32)))];
    let before = Rule::reads()
        .and(move |_| ids.fetch_add(1, Ordering::Relaxed) == 0)
        .answer(Answer::Properties(id("a")));
    let after = Rule::reads().answer(Answer::Properties(id("b")));
    let bus = against(vec![shown, before, after], "restarted");
    assert_eq!(asked(&bus).len(), 2 * READS.len(), "read again as a whole");
}

#[test]
fn a_process_keeps_its_connection_and_needs_no_thread() {
    let bus = against(vec![answers()], "kept");
    assert_eq!(asked(&bus).len(), 5 * READS.len());
    assert_eq!(
        bus.connections(),
        2,
        "the second one after the test closed the first"
    );
}

#[test]
fn a_closed_connection_leaves_its_call_unanswered_and_is_replaced() {
    let lost = Rule::on("ResetFailed").answer(Answer::Drop);
    let bus = against(vec![answers(), lost], "closed");
    assert_eq!(bus.connections(), 2);
}

#[test]
fn a_call_that_a_kept_connection_cannot_send_goes_out_once_on_a_new_one() {
    let bus = against(vec![answers()], "gone");
    assert_eq!(bus.connections(), 2);
    assert_eq!(asked(&bus).len(), 2 * READS.len());
}

#[test]
fn a_silent_manager_is_given_up_at_the_deadline() {
    let silent = Rule::on("ResetFailed").answer(Answer::Hang);
    let bus = against(vec![answers(), silent], "silent");
    assert_eq!(bus.connections(), 2);
}

#[test]
fn a_refusal_keeps_its_message_and_an_expired_call_is_never_sent() {
    // One name of systemd's own, and one that D-Bus defines.
    for name in [
        "org.freedesktop.systemd1.NoSuchUnit",
        "org.freedesktop.DBus.Error.UnknownMethod",
    ] {
        let refusal = Answer::error(name, "fixture: no");
        let bus = against(vec![Rule::any().answer(refusal)], "refused");
        assert_eq!(bus.calls().len(), 1);
    }
}

#[test]
fn a_missing_bus_proves_that_nothing_was_sent() {
    let empty = tempfile::tempdir().expect("a runtime folder without a bus");
    let output = rerun::again(module_path!(), "child")
        .env("FG_TEST_MANAGER", empty.path())
        .env(MODE, "missing")
        .output()
        .expect("call without a bus");
    rerun::passed(&output, "missing");
}

#[test]
fn the_question_who_holds_a_name_goes_on_a_connection_of_its_own() {
    let absent = || {
        Answer::error(
            "org.freedesktop.systemd1.NoSuchUnit",
            "Unit a.slice not loaded.",
        )
    };
    let bus = against(
        vec![answers(), Rule::on("GetUnit").answer(absent())],
        "held",
    );
    assert_eq!(bus.connections(), 6);
}

/// What settles the start of a process that was killed before the answer: the manager reads it, or
/// drops it, before a question that comes later, so an answer of "no such unit" stays true.
#[test]
fn real_systemd_settles_a_start_whose_sender_is_gone_before_a_later_question() {
    if !super::super::cgroup::manager::available() {
        return;
    }
    let manager = |name| Method {
        object: ROOT,
        interface: MANAGER,
        name,
    };
    for round in 0..20 {
        let unit = format!("fgtest{}gone{round}.slice", std::process::id());
        let body = submission(&unit, vec![("Description", "fixture".into())]);
        let start = request(manager("StartTransientUnit"), &body).expect("a request");
        let mut link = connect(soon()).expect("a connection");
        link.send(&[start], soon()).expect("the start is sent");
        drop(link);
        let answer = holds(&unit, soon()).expect("an answer");
        std::thread::sleep(Duration::from_millis(20));
        let later = holds(&unit, soon()).expect("an answer");
        if later {
            call(manager("StopUnit"), &(unit.as_str(), "fail"), soon()).expect("stop the unit");
        }
        assert_eq!(answer, later, "{unit}");
    }
}

#[test]
fn a_property_becomes_one_line_or_none() {
    let id: Vec<u8> = (1..=16).collect();
    let job = |id: u32| {
        let object = ObjectPath::try_from("/").expect("path");
        Variant::from(zbus::Structure::from((id, object)))
    };
    for (name, value, text) in [
        ("LoadState", Variant::from("loaded"), Some("loaded")),
        (
            "Description",
            Variant::from("a\nJob="),
            Some("[unprintable]"),
        ),
        ("ControlGroupId", Variant::from(0_u64), Some("0")),
        (
            "ManagedOOMMemoryPressureLimit",
            Variant::from(7_u32),
            Some("7"),
        ),
        (
            "InvocationID",
            Variant::from(id),
            Some("0102030405060708090a0b0c0d0e0f10"),
        ),
        ("InvocationID", Variant::from(vec![0_u8; 16]), Some("")),
        ("InvocationID", Variant::from(Vec::<u8>::new()), Some("")),
        ("InvocationID", Variant::from(vec![0_u8; 3]), None),
        ("InvocationID", Variant::from(vec![7_u8; 3]), None),
        ("InvocationID", Variant::from(""), None),
        ("ControlGroupId", Variant::from("0"), None),
        ("ControlGroupId", Variant::from(0_u32), None),
        ("Description", Variant::from(7_u32), None),
        ("Job", Variant::from(0_u32), None),
        ("Job", job(0), Some("")),
        ("Job", job(813), Some("813")),
        ("Other", Variant::from(1.5_f64), None),
    ] {
        assert_eq!(plain(name, &value).as_deref(), text, "{name}");
    }
}

#[test]
fn a_kind_of_unit_names_its_interface() {
    for (unit, kind) in [
        ("-.slice", "Slice"),
        ("a.b.scope", "Scope"),
        ("x", "X"),
        ("", ""),
    ] {
        assert_eq!(kind_interface(unit), format!("{SERVICE}.{kind}"), "{unit}");
    }
}

#[test]
fn a_unit_name_becomes_the_managers_own_label() {
    assert_eq!(unit_object("-.slice"), format!("{ROOT}/unit/_2d_2eslice"));
    assert_eq!(label("0a-b9.scope"), "_30a_2db9_2escope");
}

#[test]
fn one_idle_timer_starts_the_saver_once_with_its_home() {
    let bus = against(vec![Rule::any().answer(Answer::Empty)], "idle");
    let calls = bus.calls_to("StartTransientUnit");
    let [call] = calls.as_slice() else {
        panic!("expected one request for timer and service, got {calls:?}");
    };
    let name = call
        .first
        .as_deref()
        .unwrap()
        .strip_suffix(".timer")
        .unwrap();
    for word in [
        &format!("{name}.service"),
        "TimersMonotonic",
        r#""OnActiveSec", uint64 14400000000"#,
        r#""RemainAfterElapse", <false>"#,
        "ExecStart",
        &format!("[{:?}]", super::super::cache_save::IDLE_PROGRAM),
        "FASTGATE_HOME=/my home",
    ] {
        assert!(call.args.contains(word), "missing {word} in {}", call.args);
    }
}
