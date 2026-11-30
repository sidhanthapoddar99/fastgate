use super::*;

fn suite(event: &str, krate: &str, bin: &str, kind: &str, count: usize) -> String {
    format!(
        r#"{{"type":"suite","event":"{event}","test_count":{count},"nextest":{{"crate":"{krate}","test_binary":"{bin}","kind":"{kind}"}}}}"#
    )
}

#[test]
fn events_become_cases_named_by_binary_id() {
    let mut s = Stream::default();
    assert_eq!(
        s.read(&suite("started", "probe-pkg", "my_it", "test", 1)),
        Line::Event
    );
    let ok = r#"{"type":"test","event":"ok","name":"probe-pkg::my_it$it_works","exec_time":0.25}"#;
    let Line::Case(c) = s.read(ok) else {
        panic!("a case");
    };
    assert_eq!(c.id.0, "probe-pkg::my_it it_works");
    assert_eq!(c.duration, Some(Duration::from_millis(250)));
    let failed = r#"{"type":"test","event":"failed","name":"a::b$t","stdout":"boom"}"#;
    let Line::Case(c) = s.read(failed) else {
        panic!("a case");
    };
    assert_eq!((c.reported, c.output.as_str()), (Reported::Failed, "boom"));
    assert_eq!(s.read("   Compiling x"), Line::Other);
}

/// nextest 0.9.152's own stream for a library with a passing, a failing and an ignored
/// case: the suite ends after the failure and starts again for the rest.
const SPLIT: &str = r#"{"type":"suite","event":"started","test_count":3,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"test","event":"started","name":"p::p$tests::c"}
{"type":"test","event":"ignored","name":"p::p$tests::c"}
{"type":"test","event":"failed","name":"p::p$tests::b","exec_time":0.003,"stdout":"boom"}
{"type":"suite","event":"failed","passed":0,"failed":1,"ignored":1,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"suite","event":"started","test_count":3,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}
{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":1,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}"#;

#[test]
fn a_whole_stream_is_the_inventory_and_an_open_one_is_not() {
    let mut s = Stream::default();
    assert_eq!(s.inventory(&[]), None, "no suite started");
    let lines: Vec<&str> = SPLIT.lines().collect();
    for l in &lines[..6] {
        s.read(l);
    }
    assert_eq!(
        s.inventory(&[]),
        None,
        "the suite started again and is open"
    );
    for l in &lines[6..] {
        s.read(l);
    }
    let ids: Vec<String> = s
        .inventory(&[])
        .expect("whole")
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(
        ids,
        ["p tests::b", "p tests::a"],
        "the ignored case is not selected"
    );
}

#[test]
fn programs_that_share_a_prefix_leave_the_stream_in_doubt() {
    let mut s = Stream::default();
    s.read(&suite("started", "foo", "foo", "lib", 1));
    s.read(&suite("started", "foo", "foo", "bin", 1));
    let Line::Case(c) = s.read(r#"{"type":"test","event":"ok","name":"foo::foo$tests::works"}"#)
    else {
        panic!("a case");
    };
    assert_eq!(
        c.id.0, "?foo::foo tests::works",
        "never the library's or the binary's ID"
    );
    s.read(&suite("ok", "foo", "foo", "lib", 1));
    s.read(&suite("ok", "foo", "foo", "bin", 1));
    assert_eq!(
        s.inventory(&[]),
        None,
        "the list has to say which program is which"
    );
}

#[test]
fn binary_ids_follow_nextests_rule() {
    assert_eq!(binary_id("p-q", "p_q", "lib"), "p-q");
    assert_eq!(binary_id("p", "it", "test"), "p::it");
    assert_eq!(binary_id("p", "tool", "bin"), "p::bin/tool");
    assert_eq!(binary_id("p", "x", "mystery"), "");
}
#[cfg(test)]
mod start_tests {
    use super::*;

    #[test]
    fn a_case_that_started_and_never_ended_leaves_the_stream_in_doubt() {
        let suite = |event: &str| {
            format!(
                r#"{{"type":"suite","event":"{event}","test_count":2,"nextest":{{"crate":"p","test_binary":"p","kind":"lib"}}}}"#
            )
        };
        let mut s = Stream::default();
        for l in [
            suite("started"),
            r#"{"type":"test","event":"started","name":"p::p$tests::a"}"#.to_owned(),
            r#"{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}"#.to_owned(),
            r#"{"type":"test","event":"started","name":"p::p$tests::b"}"#.to_owned(),
            suite("ok"),
        ] {
            s.read(&l);
        }
        assert_eq!(
            s.inventory(&[]),
            None,
            "b started and never ended, so a list must say what ran"
        );
    }
}

#[cfg(test)]
mod doubt_tests {
    use super::*;

    const SUITE_START: &str = r#"{"type":"suite","event":"started","test_count":2,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}"#;
    const SUITE_OK: &str =
        r#"{"type":"suite","event":"ok","nextest":{"crate":"p","test_binary":"p","kind":"lib"}}"#;

    fn read(lines: &[&str]) -> Stream {
        let mut s = Stream::default();
        for l in lines {
            s.read(l);
        }
        s
    }

    #[test]
    fn a_start_with_no_name_leaves_the_stream_in_doubt() {
        let s = read(&[
            SUITE_START,
            r#"{"type":"test","event":"started"}"#,
            r#"{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}"#,
            SUITE_OK,
        ]);
        assert_eq!(
            s.inventory(&[]),
            None,
            "a case nobody can name may be missing"
        );
    }

    #[test]
    fn two_starts_of_one_name_need_two_ends() {
        // A library and a binary that share a prefix start cases of one event name.
        let s = read(&[
            SUITE_START,
            r#"{"type":"test","event":"started","name":"p::p$tests::a"}"#,
            r#"{"type":"test","event":"started","name":"p::p$tests::a"}"#,
            r#"{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}"#,
            SUITE_OK,
        ]);
        assert_eq!(s.inventory(&[]), None, "one of the two never ended");
    }
}

#[test]
fn an_unannounced_binary_cannot_supply_a_completion_to_the_fallback_list() {
    let mut stream = Stream::default();
    for kind in ["lib", "bin"] {
        stream.read(&suite("started", "foo", "foo", kind, 1));
    }
    for name in ["lib_case", "bin_case"] {
        stream.read(&format!(
            r#"{{"type":"test","event":"ok","name":"foo::foo${name}"}}"#
        ));
    }
    for kind in ["lib", "bin"] {
        stream.read(&format!(
            r#"{{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":0,"nextest":{{"crate":"foo","test_binary":"foo","kind":"{kind}"}}}}"#
        ));
    }
    assert!(stream.inventory(&[]).is_none());
    let mut rows: Vec<_> = ["foo lib_case", "foo::bin/foo bin_case"]
        .into_iter()
        .map(|id| CaseResult::new(CaseId(id.into()), Reported::Passed, None))
        .collect();
    assert_eq!(stream.reconcile(&rows, None, false, true), Ok(()));
    rows.push(CaseResult::new(
        CaseId("foo::foo unannounced".into()),
        Reported::Passed,
        None,
    ));
    assert!(
        stream
            .reconcile(&rows, None, false, true)
            .expect_err("missing binary")
            .contains("unannounced")
    );
}

#[test]
fn a_short_suite_needs_a_proven_stop_and_an_accounted_for_deficit() {
    let row = CaseResult::new(CaseId("p tests::b".into()), Reported::Failed, None);
    for (filtered, valid) in [(0, false), (1, true)] {
        let mut stream = Stream::default();
        stream.read(&suite("started", "p", "p", "lib", 2));
        stream.read(r#"{"type":"test","event":"failed","name":"p::p$tests::b"}"#);
        stream.read(&format!(
            r#"{{"type":"suite","event":"failed","passed":0,"failed":1,"ignored":0,"filtered_out":{filtered},"nextest":{{"crate":"p","test_binary":"p","kind":"lib"}}}}"#
        ));
        assert!(
            stream
                .reconcile(std::slice::from_ref(&row), None, false, true)
                .is_err()
        );
        assert_eq!(
            stream
                .reconcile(std::slice::from_ref(&row), None, true, true)
                .is_ok(),
            valid
        );
        assert_eq!(
            stream.first_failed_case(std::slice::from_ref(&row)),
            Some(row.id.clone())
        );
    }
}
