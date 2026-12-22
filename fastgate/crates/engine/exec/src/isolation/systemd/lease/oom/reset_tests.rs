use super::*;
use crate::rerun;
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Rule, Value};
use std::fs;
use std::path::Path;

const INVOCATION: &str = "a123456789abcdef0123456789abcdef";
const DIGIT_INVOCATION: &str = "3123456789abcdef0123456789abcdef";
const MODE: &str = "FGQ_TEST_INVOCATION_RESET";

#[test]
fn an_owned_failed_scope_is_reset_by_its_invocation() {
    if let Ok(mode) = std::env::var(MODE) {
        let invocation = if mode == "digit" {
            DIGIT_INVOCATION
        } else {
            INVOCATION
        };
        let unit = HeldUnit {
            dir: PathBuf::from("."),
            fd: Arc::new(fs::File::open(".").unwrap().into()),
            scope: Some(("fixture.scope".into(), invocation.into())),
            kills: None,
        };
        assert_eq!(unit.killed(), Ok(true));
        return;
    }
    // Each mode looks the invocation up once; a name instead of the invocation's object is
    // never reset.
    for (mode, expected, resets) in [
        ("same", "reset\n", 1),
        ("digit", "reset\n", 1),
        ("replaced", "successor failed\n", 1),
        ("named", "original failed\n", 0),
    ] {
        let fixture = tempfile::tempdir().unwrap();
        let state = fixture.path().join("state");
        fs::write(&state, "original failed\n").unwrap();
        let bus = FakeSystemd::start(manager(mode, &state)).unwrap();
        let name = "an_owned_failed_scope_is_reset_by_its_invocation";
        let output = bus
            .point(&mut rerun::scripted(module_path!(), name, fixture.path()))
            .env(MODE, mode)
            .output()
            .unwrap();
        rerun::passed(&output, mode);
        assert_eq!(
            fs::read_to_string(fixture.path().join("state")).unwrap(),
            expected,
            "{mode}"
        );
        assert_eq!(bus.calls_to("GetUnitByInvocationID").len(), 1, "{mode}");
        assert_eq!(bus.calls_to("ResetFailed").len(), resets, "{mode}");
    }
}

/// The manager's answers for `mode`: the object of the invocation, and its reset, which each
/// write the scope's new state to `state`.
fn manager(mode: &'static str, state: &Path) -> Vec<Rule> {
    let (object, first) = invocation(mode);
    let found = match mode {
        "named" => "/org/freedesktop/systemd1/unit/fixture_2escope",
        _ => object,
    };
    let write = |text: &'static str| {
        let state = state.to_owned();
        move |_: &Call| fs::write(&state, text).unwrap()
    };
    let lookup = Rule::on("GetUnitByInvocationID")
        .and(move |call| call.args.starts_with(&format!("([byte {first},")))
        .answer(Answer::Path(found.into()));
    let reset = Rule::on("ResetFailed").and(move |call| call.path == object);
    let shown = if mode == "digit" {
        DIGIT_INVOCATION
    } else {
        INVOCATION
    };
    let refused = Answer::error("org.freedesktop.DBus.Error.Failed", "fixture: no reset");
    vec![
        Rule::on("GetAll").answer(Answer::Properties(failed_scope(shown))),
        match mode {
            "replaced" => lookup.before(write("successor failed\n")),
            _ => lookup,
        },
        match mode {
            "replaced" => reset.answer(refused),
            _ => reset.before(write("reset\n")).answer(Answer::Empty),
        },
        Rule::on("ResetFailed")
            .before(write("wrong unit reset\n"))
            .answer(Answer::error(
                "org.freedesktop.DBus.Error.Failed",
                "fixture: wrong unit",
            )),
        Rule::any().answer(Answer::error(
            "org.freedesktop.DBus.Error.AccessDenied",
            "the fixture does not expect this call",
        )),
    ]
}

/// A scope that systemd recorded as killed for memory.
pub(super) fn failed_scope(invocation: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("LoadState", Value::Text("loaded".into())),
        ("ActiveState", Value::Text("failed".into())),
        ("Result", Value::Text("oom-kill".into())),
        ("InvocationID", Value::Invocation(invocation.into())),
    ]
}

/// The object path of the scope's invocation, and its first byte as the fake prints it.
fn invocation(mode: &str) -> (&'static str, &'static str) {
    if mode == "digit" {
        (
            "/org/freedesktop/systemd1/unit/_33123456789abcdef0123456789abcdef",
            "0x31",
        )
    } else {
        (
            "/org/freedesktop/systemd1/unit/a123456789abcdef0123456789abcdef",
            "0xa1",
        )
    }
}
