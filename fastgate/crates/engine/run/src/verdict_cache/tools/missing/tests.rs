use super::*;
use fastgate_store::Home;
use std::ffi::OsString;
use std::path::Path;

/// A tool of a version manager in `dir`: a question that only asks fails until the tool is there,
/// any other start runs `install` first. The file `starts` gets a line for each start.
fn managed(dir: &Path, install: &str) -> (ToolQuery, BTreeMap<String, String>) {
    let script = format!(
        "echo \"${{MISE_AUTO_INSTALL:-1}}\" >> starts
         if [ ! -e there ] && [ \"$MISE_AUTO_INSTALL\" != 0 ]; then {install}; fi
         test -e there && echo 'tool 1.2.3'"
    );
    let path = crate::verdict_cache::test_path::host();
    (
        ToolQuery::new("sh", ["-c".to_owned(), script], dir),
        BTreeMap::from([("PATH".to_owned(), path)]),
    )
}

fn starts(dir: &Path) -> Vec<String> {
    let starts = std::fs::read_to_string(dir.join("starts")).unwrap_or_default();
    starts.lines().map(str::to_owned).collect()
}

struct Tool {
    dir: tempfile::TempDir,
    query: ToolQuery,
    env: BTreeMap<String, String>,
    answers: Answers,
}

impl Tool {
    fn new(install: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = Home::fixture(dir.path().join("home")).case_keys().unwrap();
        let (query, env) = managed(dir.path(), install);
        let answers = Answers::new(keys);
        Self {
            dir,
            query,
            env,
            answers,
        }
    }

    fn effective(&self) -> Vec<(OsString, OsString)> {
        self.env.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    fn look_as(&self, start: &ToolStart) -> Result<String, String> {
        let effective = self.effective();
        let answer = self.answers.ask(&self.query, &effective, &self.env);
        let launch = (&effective[..], &self.env);
        (self.answers).note_unanswered(&self.query, launch, start, &answer);
        answer
    }

    fn look(&self) -> Result<String, String> {
        self.look_as(&ToolStart::default())
    }
}

#[test]
fn a_tool_that_is_missing_is_installed_once_and_then_answers() {
    let mut tool = Tool::new("touch there");
    assert!(tool.look().is_err());
    assert!(tool.answers.install_missing());
    assert_eq!(tool.look().unwrap().trim(), "tool 1.2.3");
    assert!(!tool.answers.install_missing());
    // Asked, started as a target starts it, and asked again.
    assert_eq!(starts(tool.dir.path()), ["0", "1", "0"]);
}

#[test]
fn a_tool_that_no_start_installs_is_started_once() {
    let mut tool = Tool::new(":");
    for _ in 0..2 {
        assert!(tool.look().is_err());
        assert!(!tool.answers.install_missing());
        tool.answers.reset();
    }
    assert_eq!(starts(tool.dir.path()), ["0", "1", "0"]);
}

/// A runner whose own start installs nothing, such as Cargo's, is not started for the key.
#[test]
fn a_tool_that_its_runner_does_not_install_is_not_started() {
    let mut tool = Tool::new("touch there");
    let start = ToolStart {
        installs: false,
        ..ToolStart::default()
    };
    assert!(tool.look_as(&start).is_err());
    assert!(!tool.answers.install_missing());
    assert_eq!(starts(tool.dir.path()), ["0"]);
}

/// The coordinator started the tool already, so no worker of the run does.
#[test]
fn a_worker_does_not_start_what_the_coordinator_started() {
    let mut tool = Tool::new(":");
    tool.answers.record_shared();
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing());
    let told = tool.answers.export_shared();
    assert!(!told.is_empty());
    let keys = Home::fixture(tool.dir.path().join("home")).case_keys();
    tool.answers = Answers::new(keys.unwrap());
    tool.answers.install_shared(told);
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing());
    assert_eq!(starts(tool.dir.path()), ["0", "1", "0"]);
}

#[test]
fn what_a_tool_says_instead_of_an_answer_is_kept() {
    let mut tool = Tool::new(":");
    tool.query.args[1] =
        "echo out; printf '\n  no \\033[31mtrust\n\nrun this\n' >&2; exit 1".into();
    let why = tool.look().unwrap_err();
    let said = tool.answers.said_instead(&why).unwrap();
    assert_eq!(said, "no [31mtrust run this");
}
