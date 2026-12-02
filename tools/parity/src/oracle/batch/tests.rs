use super::super::{Status, run_cases_with};
use super::*;
use std::fs;
use std::process::Command;

const SETUP: &str = "DEFAULT_TEST_TARGETS=(known other)\nAFFECTED_TEST_TARGETS=()\n";
const CATALOG: &str = "targets\0known\0\0";
const FIRST: &str = "case 7 0 1 1 6 0\nknown\n";
const SECOND: &str = "case 8 0 1 1 6 0\nknown\n";

fn batch_output(code: i32, body: &str) -> Output {
    Output {
        code: Some(code),
        stdout: format!("batch 2\ncatalog {} 0\n{CATALOG}{body}", CATALOG.len()),
        stderr: String::new(),
    }
}

fn frame_failure(body: String, why: &str) {
    let failure = frames::parse(&batch_output(0, &body), 7, 2).expect_err("unproved batch");
    assert!(matches!(failure, protocol::Failure::Incomplete(_)));
    assert!(failure.to_string().contains(why), "{failure}");
}

#[test]
fn a_batch_with_a_malformed_frame_fails_closed() {
    frame_failure(
        format!("{FIRST}case 8 0 1 1 6 0 extra\nknown\ndone 2\n"),
        "invalid case frame",
    );
    frame_failure(
        format!("{FIRST}case 8 0 1 1 6 0\nkn"),
        "truncated case frame",
    );
}

#[test]
fn a_batch_with_a_missing_result_fails_closed() {
    frame_failure(format!("{FIRST}done 2\n"), "invalid case frame");
}

#[test]
fn a_batch_with_a_duplicate_result_fails_closed() {
    frame_failure(format!("{FIRST}{FIRST}done 2\n"), "unexpected case ordinal");
    frame_failure(
        format!("{FIRST}{SECOND}{SECOND}done 2\n"),
        "invalid batch completion record",
    );
}

#[test]
fn a_batch_with_reordered_results_fails_closed() {
    frame_failure(
        format!("{SECOND}{FIRST}done 2\n"),
        "unexpected case ordinal",
    );
}

#[test]
fn a_batch_refuses_a_failed_relay_even_with_complete_frames() {
    let output = batch_output(2, &format!("{FIRST}{SECOND}done 2\n"));
    let failure = frames::parse(&output, 7, 2).expect_err("relay failed");
    assert!(matches!(failure, protocol::Failure::Incomplete(_)));
}

struct Fixture {
    root: tempfile::TempDir,
    oracle: Oracle,
}

impl Fixture {
    fn new(selector: &str) -> Self {
        let root = tempfile::tempdir().expect("a fixture");
        fs::write(root.path().join("targets.sh"), format!("{SETUP}{selector}")).expect("targets");
        Self {
            root,
            oracle: Oracle::new(),
        }
    }

    fn run(
        &self,
        cases: &[Vec<String>],
        deadline: Duration,
    ) -> Result<Vec<Answer>, protocol::Failure> {
        let root = self.root.path();
        let output = capture(
            &self.oracle,
            root,
            Some(&root.join("targets.sh")),
            cases,
            1,
            deadline,
        )?;
        frames::parse(&output, 1, cases.len())
    }

    fn fifo(&self, name: &str) {
        let status = fastgate_process::process::tree::with_parallel_children(|| {
            Command::new("mkfifo")
                .arg(self.root.path().join(name))
                .status()
                .expect("fixture FIFO")
        })
        .expect("fixture FIFO can start");
        assert!(status.success());
    }
}

#[test]
fn a_batch_rejects_unknown_native_target_names() {
    let fixture = Fixture::new("changed_test_targets() { printf 'private-test-token\\n'; }");
    let failure = fixture
        .run(&[vec!["path".into()]], DEADLINE)
        .expect_err("unknown target");
    assert_eq!(
        failure.to_string(),
        "Studio oracle case 1 has 1 unknown field(s) in its selection"
    );
}

#[test]
fn a_batch_rejects_a_malformed_declaration_catalog() {
    let fixture = Fixture::new(
        "DEFAULT_TEST_TARGETS=(known INVALID)\nchanged_test_targets() { printf 'known\\n'; }",
    );
    let failure = fixture
        .run(&[vec!["path".into()]], DEADLINE)
        .expect_err("bad catalog");
    assert_eq!(
        failure.to_string(),
        "Studio oracle case 1 has 1 unknown field(s) in its catalog"
    );
}

#[test]
fn a_batch_fails_on_an_unproved_selector_exit() {
    for body in ["exit 0", "printf 'known\\n'; return 9"] {
        let fixture = Fixture::new(&format!("changed_test_targets() {{ {body}; }}"));
        let failure = fixture
            .run(&[vec!["path".into()]], DEADLINE)
            .expect_err("unproved exit");
        assert!(
            failure
                .to_string()
                .contains("invalid selector exit or completion proof")
        );
    }
}

#[test]
fn a_batch_fails_when_the_selector_hangs() {
    let fixture = Fixture::new(
        "changed_test_targets() { : > \"$CTL_ROOT/started\"; IFS= read -r line < \"$CTL_ROOT/gate\"; }",
    );
    fixture.fifo("gate");
    let failure = fixture
        .run(&[vec!["path".into()]], Duration::from_secs(1))
        .expect_err("deadline");
    assert!(matches!(failure, protocol::Failure::Incomplete(_)));
    assert!(fixture.root.path().join("started").is_file());
}

#[test]
fn a_batch_waits_for_eof_even_after_the_selector_returns() {
    let fixture = Fixture::new(
        r#"
changed_test_targets() {
    if [[ ${ORACLE_PATHS[0]} == first ]]; then
        ( exec >/dev/null; : > "$CTL_ROOT/started"; IFS= read -r line < "$CTL_ROOT/gate" ) &
    else
        : > "$CTL_ROOT/next"
    fi
    printf 'known\n'
}
"#,
    );
    fixture.fifo("gate");
    let cases = [vec!["first".into()], vec!["second".into()]];
    let failure = fixture
        .run(&cases, Duration::from_secs(1))
        .expect_err("stderr writer");
    assert!(matches!(failure, protocol::Failure::Incomplete(_)));
    assert!(fixture.root.path().join("started").is_file());
    assert!(!fixture.root.path().join("next").exists());
}

#[test]
fn a_batch_caps_each_case_stream() {
    for redirect in ["", " >&2"] {
        let fixture = Fixture::new(&format!(
            "changed_test_targets() {{ head -c 2097152 /dev/zero{redirect}; }}"
        ));
        let failure = fixture
            .run(&[vec!["path".into()]], DEADLINE)
            .expect_err("excess output");
        assert!(
            failure.to_string().contains("bounded") || failure.to_string().contains("complete")
        );
    }
}

#[test]
fn a_batch_matches_isolated_native_answers_for_empty_and_odd_paths() {
    let fixture = Fixture::new(
        r#"
declare -A expected=(['-é \star *']='other')
printf 'loaded\n' >> "$CTL_ROOT/loaded"
if IFS= read -r -d '' ignored; then exit 2; fi
changed_test_targets() {
    IFS= read -r -d '' ignored && exit 0
    [[ ${leaked+x} || -z ${ORACLE_PATHS[0]:-} ]] &&
        die 'no Studio source differs from HEAD'
    leaked=1
    if [[ ${ORACLE_PATHS[0]} == docs ]]; then
        say '  suites: none — only documentation changed'
    else
        printf '%s\n' "${expected[${ORACLE_PATHS[0]}]:-known}"
    fi
}
"#,
    );
    let cases = [
        vec!["-é \\star *".into()],
        vec!["docs".into()],
        vec![],
        vec!["known".into()],
    ];
    let root = fixture.root.path();
    let old = run_cases_with(root, Some(&root.join("targets.sh")), &cases);
    let marker = root.join("loaded");
    fs::write(&marker, "").expect("clear the load count");
    let new = fixture.run(&cases, DEADLINE).expect("batch passed");
    assert_eq!(fs::read_to_string(marker).expect("load count"), "loaded\n");
    assert_eq!(new, old);
    assert_eq!(
        new.iter().map(|answer| answer.status).collect::<Vec<_>>(),
        [
            Status::Selected,
            Status::Docs,
            Status::Empty,
            Status::Selected
        ]
    );
    assert!(new[0].targets.contains("other"));
}
