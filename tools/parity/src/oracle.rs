//! Studio's own selection, with bounded captures and fresh pipes for each case.

use crate::studio::isolated;
use fastgate_process::process::capture::{Failed, Output, Session};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Component, Path};
use std::process::Command;
use std::time::Duration;

mod batch;
mod protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Selected,
    Unowned,
    NoReach,
    Docs,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: Status,
    pub targets: BTreeSet<String>,
}

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/studio-oracle.sh");
const LIMIT: usize = 1024 * 1024 - 1;
const DEADLINE: Duration = Duration::from_secs(120);

struct Oracle(tempfile::TempDir, Result<Session, Failed>);

impl Oracle {
    fn new() -> Self {
        Self(
            tempfile::tempdir().expect("a temporary folder"),
            Session::new(),
        )
    }

    fn isolated(&self, program: &str) -> Command {
        let home = self.0.path();
        let mut command = isolated(program, home);
        command.current_dir(home).env("TMPDIR", home);
        command
    }

    fn run(
        &self,
        args: &[&OsStr],
        paths: &[String],
        case: usize,
        limit: Duration,
    ) -> Result<Output, String> {
        let mut command = self.isolated("bash");
        command.arg(ORACLE).args(args);
        self.capture(&command, case_input(paths), case, limit)
    }

    fn capture(
        &self,
        command: &Command,
        input: Vec<u8>,
        case: usize,
        limit: Duration,
    ) -> Result<Output, String> {
        let session = self
            .1
            .as_ref()
            .map_err(|_| format!("Studio oracle case {case} could not start its supervisor"))?;
        session
            .run(command, true, input, limit, LIMIT)
            .map_err(|error| {
                let reason = match error {
                    Failed::Start(_) | Failed::Refused(_) => "could not start",
                    Failed::Timeout(_) => "passed its deadline",
                    Failed::Incomplete(_) => "did not return bounded, complete output",
                };
                format!("Studio oracle case {case} {reason}")
            })
    }
}

fn case_input(paths: &[String]) -> Vec<u8> {
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    input.push(0);
    input
}

fn or_stop<T>(result: Result<T, String>) -> T {
    result.unwrap_or_else(|why| panic!("{why}"))
}

fn require_selection<T>(result: Result<T, protocol::Failure>) -> T {
    result.unwrap_or_else(|why| {
        if matches!(why, protocol::Failure::Incomplete(_))
            && let Some(receipt) = std::env::var_os("FASTGATE_PARITY_INCOMPLETE")
            && let Err(error) = std::fs::File::create_new(receipt)
        {
            assert_eq!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists,
                "could not write the parity worker status"
            );
        }
        panic!("{why}")
    })
}

fn invoke_cases<T>(
    leading: &[&OsStr],
    cases: &[Vec<String>],
    offset: usize,
    parse: impl Fn(Output, usize) -> Result<T, protocol::Failure>,
) -> Vec<T> {
    let oracle = Oracle::new();
    cases
        .iter()
        .enumerate()
        .map(|(index, paths)| {
            let case = offset + index + 1;
            assert!(
                valid_paths(paths),
                "Studio oracle case {case} has an invalid input path"
            );
            let output = or_stop(oracle.run(leading, paths, case, DEADLINE));
            require_selection(parse(output, case))
        })
        .collect()
}

/// Studio's test selection for each case, in order.
pub fn run_cases(studio: &Path, cases: &[Vec<String>]) -> Vec<Answer> {
    run_cases_with(studio, None, cases)
}

/// As [run_cases], sourcing a replacement targets.sh when one is supplied.
pub fn run_cases_with(studio: &Path, targets: Option<&Path>, cases: &[Vec<String>]) -> Vec<Answer> {
    run_tests(studio, targets, cases, 1)
}

pub(crate) fn run_batched(studio: &Path, cases: &[Vec<String>], workers: usize) -> Vec<Answer> {
    parallel_cases(cases, workers, |chunk, offset| {
        let oracle = Oracle::new();
        chunk
            .chunks(batch::SIZE)
            .enumerate()
            .flat_map(|(i, paths)| {
                let first = offset + i * batch::SIZE + 1;
                require_selection(batch::run(&oracle, studio, paths, first))
            })
            .collect()
    })
}

fn run_tests(
    studio: &Path,
    targets: Option<&Path>,
    cases: &[Vec<String>],
    workers: usize,
) -> Vec<Answer> {
    let mut args = Vec::new();
    if let Some(t) = targets {
        args.extend(["--targets".as_ref(), t.as_os_str()]);
    }
    args.extend(["--tests".as_ref(), studio.as_os_str()]);
    let parse =
        |output: Output, case| protocol::tests(&output, case, false).map(|(answer, _)| answer);
    parallel_cases(cases, workers, |chunk, offset| {
        invoke_cases(&args, chunk, offset, parse)
    })
}

fn parallel_cases<T: Send>(
    cases: &[Vec<String>],
    workers: usize,
    run: impl Fn(&[Vec<String>], usize) -> Vec<T> + Sync,
) -> Vec<T> {
    if cases.is_empty() {
        return Vec::new();
    }
    if workers <= 1 || cases.len() == 1 {
        return run(cases, 0);
    }

    let chunk_size = cases.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let threads: Vec<_> = cases
            .chunks(chunk_size)
            .enumerate()
            .map(|(index, chunk)| {
                let run = &run;
                scope.spawn(move || run(chunk, index * chunk_size))
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| match thread.join() {
                Ok(answers) => answers,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}

/// Selects the Studio check units for the requested rung and cases.
pub fn run_checks(studio: &Path, rung: &str, cases: &[Vec<String>]) -> Vec<BTreeSet<String>> {
    invoke_cases(
        &["--checks".as_ref(), studio.as_os_str(), rung.as_ref()],
        cases,
        0,
        |output, case| protocol::checks(&output, case),
    )
}

/// Studio's selection and changed paths in a Git repository.
pub fn run_repo(studio: &Path, repo: &Path, reference: &str) -> (Answer, Vec<String>) {
    let out = or_stop(Oracle::new().run(
        &[
            "--repo".as_ref(),
            studio.as_os_str(),
            repo.as_os_str(),
            reference.as_ref(),
        ],
        &[],
        1,
        DEADLINE,
    ));
    require_selection(protocol::tests(&out, 1, true))
}

fn valid_paths(paths: &[String]) -> bool {
    paths
        .iter()
        .all(|path| path_field(path) && !path.contains('\0'))
}

fn path_field(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\r', '\n', '\t'])
        && Path::new(path)
            .components()
            .all(|p| matches!(p, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new(body: &str) -> Self {
            let d = tempfile::tempdir().expect("fixture");
            std::fs::write(
                d.path().join("targets.sh"),
                format!("DEFAULT_TEST_TARGETS=(known)\nAFFECTED_TEST_TARGETS=()\n{body}"),
            )
            .expect("targets");
            Self(d)
        }

        fn run(&self, oracle: &Oracle, limit: Duration) -> Result<Output, String> {
            let dir = self.0.path();
            oracle.run(
                &[
                    "--targets".as_ref(),
                    dir.join("targets.sh").as_os_str(),
                    "--tests".as_ref(),
                    dir.as_os_str(),
                ],
                &["changed".into()],
                1,
                limit,
            )
        }
    }

    #[test]
    fn parallel_oracle_cases_keep_the_same_answers_in_order() {
        let fixture = Fixture::new(
            r#"
DEFAULT_TEST_TARGETS=(known other)
changed_test_targets() {
    printf '%s\n' "${ORACLE_PATHS[0]}"
}
"#,
        );
        let root = fixture.0.path();
        let targets = root.join("targets.sh");
        let cases: Vec<_> = [
            "known", "other", "known", "other", "other", "known", "other",
        ]
        .map(|path| vec![path.to_owned()])
        .into();
        let serial = run_cases_with(root, Some(&targets), &cases);
        assert_eq!(serial.len(), cases.len());
        assert_ne!(serial[0], serial[1]);
        assert_eq!(run_tests(root, Some(&targets), &cases, 3), serial);
    }

    #[test]
    fn a_native_unknown_target_is_reported_only_by_case_and_count() {
        let f = Fixture::new("changed_test_targets() { printf '%s\\n' known private-test-token; }");
        let output = f.run(&Oracle::new(), DEADLINE).expect("process completed");
        assert_eq!(
            protocol::tests(&output, 7, false)
                .expect_err("unexpected target")
                .to_string(),
            "Studio oracle case 7 has 1 unknown field(s) in its selection"
        );
    }

    #[test]
    fn a_case_with_a_surviving_writer_cannot_return_an_answer() {
        let f = Fixture::new(
            r#"
changed_test_targets() {
    case ${ORACLE_PATHS[0]} in
        changed)
            (
                : > "$CTL_ROOT/started"
                IFS= read -r line < "$CTL_ROOT/release"
                printf 'known\n'
                printf 'done\n' > "$CTL_ROOT/finished"
            ) &
            ;;
        second)
            printf 'go\n' > "$CTL_ROOT/release"
            IFS= read -r line < "$CTL_ROOT/finished"
            ;;
    esac
}
"#,
        );
        let dir = f.0.path();
        let made = fastgate_process::process::tree::with_parallel_children(|| {
            Command::new("mkfifo")
                .args([dir.join("release"), dir.join("finished")])
                .status()
                .expect("fixture FIFOs")
        })
        .expect("fixture FIFOs can start");
        assert!(made.success());
        let oracle = Oracle::new();
        let error = f
            .run(&oracle, Duration::from_secs(1))
            .expect_err("writer is still live");
        assert!(
            error.contains("bounded, complete output") || error.contains("passed its deadline")
        );
        assert!(dir.join("started").is_file());
        assert_eq!(
            std::fs::read_dir(oracle.0.path()).expect("scratch").count(),
            0
        );
    }

    #[test]
    fn check_results_use_the_selected_declaration_even_with_sparse_indices() {
        let fixture = Fixture::new(
            r#"
CHECK_UNITS=([0]='api old-app py' [2]='web web-app js' [3]='docs docs-app fmt')
check_select() { CHECK_UNITS[2]='web new-web-app js'; }
check_unit_selected() { [[ $1 == 2 ]]; }
check_unit() { UNIT_ONLY=; }
"#,
        );
        let dir = fixture.0.path();
        let output = Oracle::new()
            .run(
                &[
                    "--targets".as_ref(),
                    dir.join("targets.sh").as_os_str(),
                    "--checks".as_ref(),
                    dir.as_os_str(),
                    "lint".as_ref(),
                ],
                &[],
                1,
                DEADLINE,
            )
            .expect("completed");
        let answer = protocol::checks(&output, 1).expect("known selected declaration");
        assert_eq!(answer, BTreeSet::from(["web new-web-app js".into()]));
    }

    #[test]
    fn studio_helpers_have_no_access_to_the_paths_on_stdin() {
        let fixture = Fixture::new(
            r#"
IFS= read -r -d '' ignored || :
changed_test_targets() {
    [[ ${ORACLE_PATHS[*]} == changed ]] || exit 0
    printf 'known\n'
}
"#,
        );
        let output = fixture
            .run(&Oracle::new(), DEADLINE)
            .expect("process completed");
        let (answer, _) = protocol::tests(&output, 1, false).expect("completed selection");
        assert_eq!(answer.targets, BTreeSet::from(["known".into()]));
    }

    #[test]
    fn a_second_case_needs_its_own_matching_completion_receipt() {
        let fixture = Fixture::new(
            r#"
CHECK_UNITS=('api app py')
check_select() { :; }
check_unit_selected() {
    [[ ${ORACLE_PATHS[0]} == first ]] || exit 0
}
check_unit() { UNIT_ONLY=; }
"#,
        );
        let dir = fixture.0.path();
        let targets = dir.join("targets.sh");
        let args = [
            "--targets".as_ref(),
            targets.as_os_str(),
            "--checks".as_ref(),
            dir.as_os_str(),
            "lint".as_ref(),
        ];
        let oracle = Oracle::new();
        let mut first = oracle
            .run(&args, &["first".into()], 1, DEADLINE)
            .expect("first process completed");
        assert_eq!(
            protocol::checks(&first, 1).expect("first case completed"),
            BTreeSet::from(["api app py".into()])
        );
        let second = oracle
            .run(&args, &["second".into()], 2, DEADLINE)
            .expect("second process exited cleanly without selecting");
        let failure = protocol::checks(&second, 2).expect_err("missing receipt");
        assert!(matches!(failure, protocol::Failure::Incomplete(_)));
        assert_eq!(
            failure.to_string(),
            "Studio oracle case 2 returned an invalid completion receipt"
        );
        first.stdout = first.stdout.replace("done 1\n", "done 2\n");
        let failure = protocol::checks(&first, 1).expect_err("contradictory receipt");
        assert!(matches!(failure, protocol::Failure::Incomplete(_)));
        assert_eq!(
            failure.to_string(),
            "Studio oracle case 1 returned an invalid completion record count"
        );
    }

    #[test]
    fn a_selector_error_after_one_unit_leaves_the_case_incomplete() {
        let fixture = Fixture::new(
            r#"
CHECK_UNITS=('api app py' 'web app js' 'docs app fmt')
check_select() { :; }
check_unit_selected() {
    case $1 in
        0) return 0 ;;
        1) return 1 ;;
        2) return 2 ;;
    esac
}
check_unit() { UNIT_ONLY=; }
"#,
        );
        let dir = fixture.0.path();
        let output = Oracle::new()
            .run(
                &[
                    "--targets".as_ref(),
                    dir.join("targets.sh").as_os_str(),
                    "--checks".as_ref(),
                    dir.as_os_str(),
                    "lint".as_ref(),
                ],
                &[],
                1,
                DEADLINE,
            )
            .expect("process returned the failed decision");
        assert_eq!(output.code, Some(2));
        assert!(output.stdout.ends_with("api app py\n"));
        assert!(matches!(
            protocol::checks(&output, 1),
            Err(protocol::Failure::Incomplete(_))
        ));
    }

    #[test]
    fn the_oracle_caps_both_streams_and_retains_no_raw_file() {
        for redirect in ["", " >&2"] {
            let f = Fixture::new(&format!(
                "changed_test_targets() {{ head -c 2097152 /dev/zero{redirect} || :; }}"
            ));
            let oracle = Oracle::new();
            let error = f.run(&oracle, DEADLINE).expect_err("unbounded");
            assert!(error.contains("bounded, complete output"));
            assert_eq!(
                std::fs::read_dir(oracle.0.path()).expect("scratch").count(),
                0
            );
        }
    }
}
