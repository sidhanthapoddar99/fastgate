//! Studio's own selection, run through `studio-oracle.sh`.

use crate::reference;
use crate::studio::isolated;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;
use std::process::Command;

/// Which case of the selection an answer came from. fast-gate's outcomes map onto the same words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Selected,
    /// A path had no owner, so every default target runs.
    Unowned,
    /// The change reached no target, so every default target runs.
    NoReach,
    /// Only ignored paths changed: nothing runs.
    Docs,
    /// Nothing changed.
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: Status,
    pub targets: BTreeSet<String>,
}

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/studio-oracle.sh");

fn parse(line: &str) -> Answer {
    let (status, rest) = line.split_once('\t').unwrap_or((line, ""));
    let status = match status {
        "selected" => Status::Selected,
        "unowned" => Status::Unowned,
        "noreach" => Status::NoReach,
        "docs" => Status::Docs,
        "empty" => Status::Empty,
        _ => panic!("the oracle returned an unknown selection status"),
    };
    Answer {
        status,
        targets: rest
            .split(' ')
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect(),
    }
}

fn oracle(args: &[&OsStr]) -> String {
    let home = tempfile::tempdir().expect("a temporary folder");
    let (mut command, _capture) = oracle_command(home.path(), args);
    reference::run(&mut command, "Studio selection oracle", 0)
        .unwrap_or_else(|error| panic!("{error}"))
        .stdout
}

// The shell opens and unlinks these files before it captures any tool output, so no exit
// can leave a named file containing a raw stream. The Rust caller keeps the files alive.
fn oracle_command(home: &Path, args: &[&OsStr]) -> (Command, [File; 2]) {
    let files = ["oracle-out", "oracle-err"]
        .map(|name| File::create_new(home.join(name)).expect("a private capture"));
    let mut command = isolated("bash", home);
    command
        .arg(ORACLE)
        .args(args)
        .current_dir(home)
        .env("TMPDIR", home)
        .env("FASTGATE_ORACLE_HANDOFF", home);
    (command, files)
}

/// Studio's answer for each case, in order. A path holding a tab or a newline cannot be passed to
/// the oracle, so it fails the check instead of being split.
pub fn run_cases(studio: &Path, cases: &[Vec<String>]) -> Vec<Answer> {
    run_cases_with(studio, None, cases)
}

/// As [`run_cases`], sourcing `targets` instead of the checkout's own targets.sh when one is given.
pub fn run_cases_with(studio: &Path, targets: Option<&Path>, cases: &[Vec<String>]) -> Vec<Answer> {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("cases.txt");
    let mut text = String::new();
    for case in cases {
        for p in case {
            assert!(
                !p.contains(['\t', '\n']),
                "the oracle cannot take a path containing a tab or line break"
            );
        }
        text.push_str(&case.join("\t"));
        text.push('\n');
    }
    std::fs::write(&file, text).expect("the cases file is written");
    let mut args: Vec<&std::ffi::OsStr> = Vec::new();
    if let Some(t) = targets {
        args.extend(["--targets".as_ref(), t.as_os_str()]);
    }
    args.extend([studio.as_os_str(), file.as_os_str()]);
    let out = oracle(&args);
    let answers: Vec<Answer> = out.lines().map(parse).collect();
    assert_eq!(answers.len(), cases.len(), "the oracle answered every case");
    answers
}

/// Studio's lint or typecheck selection for each case, in order: the CHECK_UNITS lines the rung
/// would check, as Studio expands them. A case with no path is the rung's full run.
pub fn run_checks(studio: &Path, rung: &str, cases: &[Vec<String>]) -> Vec<BTreeSet<String>> {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("cases.txt");
    let mut text = String::new();
    for case in cases {
        assert!(
            case.iter().all(|p| !p.contains(['\t', '\n'])),
            "the oracle cannot take a path containing a tab or line break"
        );
        text.push_str(&case.join("\t"));
        text.push('\n');
    }
    std::fs::write(&file, text).expect("the cases file is written");
    let out = oracle(&[
        "--checks".as_ref(),
        rung.as_ref(),
        studio.as_os_str(),
        file.as_os_str(),
    ]);
    let answers: Vec<BTreeSet<String>> = out.lines().map(parse_checks).collect();
    assert_eq!(answers.len(), cases.len(), "the oracle answered every case");
    answers
}

fn parse_checks(line: &str) -> BTreeSet<String> {
    let mut fields = line.split('\t');
    assert!(
        fields.next() == Some("units"),
        "the oracle returned an unknown check selection status"
    );
    fields.filter(|f| !f.is_empty()).map(String::from).collect()
}

/// Studio's answer in a real git repo, with Studio's own changed_paths, and the paths it counted.
pub fn run_repo(studio: &Path, repo: &Path, reference: &str) -> (Answer, Vec<String>) {
    let out = oracle(&[
        "--repo".as_ref(),
        studio.as_os_str(),
        repo.as_os_str(),
        reference.as_ref(),
    ]);
    let mut lines = out.lines();
    let answer = parse(lines.next().expect("a case line"));
    let paths = lines
        .next()
        .and_then(|l| l.strip_prefix("paths"))
        .expect("a paths line")
        .split('\t')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    (answer, paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new(body: &str) -> Self {
            let dir = tempfile::tempdir().expect("a temporary folder");
            std::fs::write(dir.path().join("targets.sh"), body).expect("targets");
            std::fs::write(dir.path().join("cases"), "main\n").expect("one case");
            Self { dir }
        }

        fn command(&self, scratch: &Path) -> (Command, [File; 2]) {
            let root = self.dir.path();
            oracle_command(
                scratch,
                &[
                    "--targets".as_ref(),
                    root.join("targets.sh").as_os_str(),
                    root.as_os_str(),
                    root.join("cases").as_os_str(),
                ],
            )
        }
    }

    #[test]
    fn the_oracle_caps_both_streams_before_the_shell_can_accept_truncated_data() {
        for redirect in ["", " >&2"] {
            let fixture = Fixture::new(&format!(
                "changed_test_targets() {{ head -c 2097152 /dev/zero{redirect} || :; }}"
            ));
            let scratch = tempfile::tempdir().expect("scratch");
            let (mut command, capture) = fixture.command(scratch.path());
            let failed = reference::run(&mut command, "oracle", 0).expect_err("truncated");
            assert!(failed.contains("exited Some(1)"), "{failed}");
            let bytes = |file: &File| file.metadata().expect("capture").len();
            assert_eq!(capture.iter().map(bytes).max(), Some(1048576));
            assert_eq!(
                std::fs::read_dir(scratch.path())
                    .expect("directory")
                    .count(),
                0
            );
        }
    }

    #[test]
    fn timing_out_the_oracle_leaves_no_named_raw_stream() {
        let fixture = Fixture::new(
            "changed_test_targets() { echo private-test-token; echo private-test-token >&2; tail -f /dev/null; }",
        );
        let scratch = tempfile::tempdir().expect("scratch");
        let (mut command, capture) = fixture.command(scratch.path());
        let result = fast_gate_lint::run_command(&mut command, std::time::Duration::from_secs(1));
        assert!(matches!(
            result,
            Err(fast_gate_lint::ProcessFailure::Timeout(_))
        ));
        assert!(
            capture
                .iter()
                .all(|file| file.metadata().expect("capture").len() > 0)
        );
        assert_eq!(
            std::fs::read_dir(scratch.path())
                .expect("directory")
                .count(),
            0
        );
    }

    #[test]
    fn an_unknown_check_status_does_not_echo_the_received_field() {
        let failed = std::panic::catch_unwind(|| parse_checks("private-test-token\tother"))
            .expect_err("bad status");
        assert_eq!(
            failed.downcast_ref::<&str>().copied(),
            Some("the oracle returned an unknown check selection status")
        );
    }
}
