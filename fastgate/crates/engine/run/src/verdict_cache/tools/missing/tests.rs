use super::*;
use fastgate_store::Home;
use std::ffi::OsString;
use std::path::Path;

/// A tool of a version manager in `dir`, asked for its version: a question that only asks fails until the tool is there,
/// any other start runs `install` first. The file `starts` gets a line for each start.
fn managed(dir: &Path, install: &str) -> (ToolQuery, BTreeMap<String, String>) {
    let script = format!(
        "echo \"${{MISE_AUTO_INSTALL:-1}}\" >> starts
         if [ ! -e there ] && [ \"$MISE_AUTO_INSTALL\" != 0 ]; then {install}; fi
         test -e there && echo 'tool 1.2.3'"
    );
    std::fs::write(dir.join("version"), script).unwrap();
    let path = crate::verdict_cache::test_path::host();
    (
        ToolQuery::new("sh", ["version"], dir),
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
    limit: Duration,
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
            limit: Duration::from_secs(60),
        }
    }

    fn effective(&self) -> Vec<(OsString, OsString)> {
        self.env.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    fn look_as(&self, start: &ToolStart) -> Result<String, String> {
        let effective = self.effective();
        let answer = self.answers.ask(&self.query, &effective, &self.env);
        let launch = (&effective[..], &self.env);
        let start = (start, self.limit);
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
    assert!(tool.answers.install_missing(&|_| ()));
    assert_eq!(tool.look().unwrap().trim(), "tool 1.2.3");
    assert!(!tool.answers.install_missing(&|_| ()));
    // Asked, started as a target starts it, and asked again.
    assert_eq!(starts(tool.dir.path()), ["0", "1", "0"]);
}

#[test]
fn a_tool_that_no_start_installs_is_started_once() {
    let mut tool = Tool::new(":");
    for _ in 0..2 {
        assert!(tool.look().is_err());
        assert!(!tool.answers.install_missing(&|_| ()));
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
    assert!(!tool.answers.install_missing(&|_| ()));
    assert_eq!(starts(tool.dir.path()), ["0"]);
}

/// The coordinator started the tool already, so no worker of the run does.
#[test]
fn a_worker_does_not_start_what_the_coordinator_started() {
    let mut tool = Tool::new(":");
    tool.answers.record_shared();
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing(&|_| ()));
    let told = tool.answers.export_shared();
    assert!(!told.is_empty());
    let keys = Home::fixture(tool.dir.path().join("home")).case_keys();
    tool.answers = Answers::new(keys.unwrap());
    tool.answers.install_shared(told);
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing(&|_| ()));
    assert_eq!(starts(tool.dir.path()), ["0", "1", "0"]);
}

/// Only the question for a version does nothing else.
#[test]
fn a_question_for_more_than_a_version_is_not_started_again() {
    let mut tool = Tool::new("touch there");
    tool.query.args.push("list".to_owned());
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing(&|_| ()));
    assert_eq!(starts(tool.dir.path()), ["0"]);
}

/// A start ends with the time of its target, together with all that it started.
#[test]
fn a_start_ends_with_the_time_of_its_target() {
    let mut tool = Tool::new("(sleep 2; touch late) & sleep 60");
    tool.limit = Duration::from_millis(300);
    assert!(tool.look().is_err());
    let began = Instant::now();
    assert!(!tool.answers.install_missing(&|_| ()));
    assert!(began.elapsed() < Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(2300));
    assert!(!tool.dir.path().join("late").exists());
}

/// Two processes of one machine never install at once: the second waits for its turn, no longer
/// than its target's time.
#[test]
fn one_process_at_a_time_starts_a_missing_tool() {
    let mut tool = Tool::new("touch there");
    let home = tool.dir.path().join("home");
    tool.answers.take_turns_in(&home);
    let other = open_private_lock(&home.join(TURN), "a lock").unwrap();
    let other = FileLock::exclusive(other).unwrap();
    tool.limit = Duration::from_millis(300);
    assert!(tool.look().is_err());
    assert!(!tool.answers.install_missing(&|_| ()));
    assert_eq!(starts(tool.dir.path()), ["0"], "the other one has the turn");
    drop(other);
    let keys = Home::fixture(&home).case_keys().unwrap();
    tool.answers = Answers::new(keys);
    tool.answers.take_turns_in(&home);
    tool.limit = Duration::from_secs(60);
    assert!(tool.look().is_err());
    assert!(tool.answers.install_missing(&|_| ()));
}

/// The message on a tool that fails with `script`.
fn said(script: &str, env: &[(&str, &str)]) -> String {
    told(script, env).to_string()
}

fn told(script: &str, env: &[(&str, &str)]) -> Told {
    let mut tool = Tool::new(":");
    std::fs::write(tool.dir.path().join("version"), script).unwrap();
    let env = env.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
    tool.env.extend(env);
    let why = tool.look().unwrap_err();
    tool.answers.said_instead(&why).unwrap()
}

#[test]
fn what_a_tool_says_instead_of_an_answer_is_kept() {
    let script = "echo out; printf '\n  no \\033[31mtrust\n\nrun this\n' >&2; exit 1";
    let said = said(script, &[]);
    assert!(said.ends_with(" It said: no trust run this"), "{said}");
}

/// A credential that the cut would halve is masked before it.
#[test]
fn a_credential_is_masked_before_the_words_are_cut() {
    const SECRET: &str = "made-up-pa55word-of-many-letters";
    let env = [("API_TOKEN", SECRET)];
    for before in 270..300 {
        let script = format!("printf '%0{before}d %s' 0 \"$API_TOKEN\" >&2; exit 1");
        let said = said(&script, &env);
        assert!(!said.contains("made"), "{before}: {said}");
    }
    let coloured = "printf 'made-up-\\033[1mpa55word-of-many-letters' >&2; exit 1";
    assert!(!said(coloured, &env).contains("pa55word"));
    let url = "echo 'from https://ghp_1@h/a and https://u:p\u{e4}ss@h/b' >&2; exit 1";
    let said = said(url, &[]);
    assert!(
        said.ends_with("https://[redacted]@h/a and https://[redacted]@h/b"),
        "{said}"
    );
}

/// The reason of a target can name the question of its version manager in words of its own.
#[test]
fn a_tool_that_was_waited_for_in_vain_is_told_with_what_to_do() {
    let mut tool = Tool::new("true");
    std::fs::write(tool.dir.path().join("version"), "exec sleep 30").unwrap();
    let effective = tool.effective();
    let limit = Duration::from_millis(300);
    let answer = (tool.answers).ask_within(&tool.query, &effective, &tool.env, limit);
    let why = answer.unwrap_err();
    let manager = format!("the version of `x` could not be read ({why})");
    for why in [&why, &manager] {
        let told = tool.answers.said_instead(why).expect("a message");
        let told = told.to_string();
        assert!(
            told.contains("each run waits for it. Start it by hand"),
            "{told}"
        );
    }
    std::fs::write(tool.dir.path().join("version"), "echo broken >&2; exit 1").unwrap();
    tool.answers.reset();
    let answer = tool.answers.ask(&tool.query, &effective, &tool.env);
    let told = tool
        .answers
        .said_instead(&answer.unwrap_err())
        .expect("a message")
        .to_string();
    assert!(told.contains("broken") && !told.contains("waits"), "{told}");
    assert!(tool.answers.said_instead("another reason").is_none());
}

/// What mise 2026.9.11 and 2026.12.15 write, plain, in colour and with `MISE_VERBOSE`. A shim writes it too.
#[test]
fn a_config_file_that_mise_does_not_trust_is_named_with_the_command_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_str().unwrap();
    std::fs::create_dir(dir.path().join("my app")).unwrap();
    for file in ["mise.toml", "my app/.mise.toml"] {
        std::fs::write(dir.path().join(file), "").unwrap();
    }
    let written = |start: &str, file: &str| {
        format!(
            "printf '%b' '{start}error parsing config file: {file}\\n{start}Config files in {file} \
             are not trusted.\\nTrust them with `mise trust`.\\n' >&2; exit 1"
        )
    };
    let (plain, spaced) = (format!("{home}/mise.toml"), "~/my app/.mise.toml");
    let coloured = "\\033[31mmise\\033[0m \\033[31mERROR\\033[0m ";
    for (start, file, named, next) in [
        (
            "mise ERROR ",
            &plain[..],
            &plain,
            format!("mise trust {plain}"),
        ),
        (coloured, &plain, &plain, format!("mise trust {plain}")),
        (
            "   1: \\033[91m",
            spaced,
            &format!("{home}/my app/.mise.toml"),
            format!("mise trust '{home}/my app/.mise.toml'"),
        ),
    ] {
        let told = told(&written(start, file), &[("HOME", home)]);
        let because = format!(", because mise does not trust `{named}`, so no pass ");
        assert!(told.to_string().starts_with(&because), "{told}");
        assert!(
            told.to_string().ends_with(&format!(" then run `{next}`.")),
            "{told}"
        );
        assert_eq!(told.next, Some(next));
    }

    // A command with a mask in it, or for a file that is not there, repairs nothing.
    let env = [("HOME", home), ("API_TOKEN", "made-up-pa55word")];
    std::fs::write(dir.path().join("made-up-pa55word.toml"), "").unwrap();
    for file in ["~/made-up-pa55word.toml", "/none/mise.toml"] {
        let told = told(&written("", file), &env);
        assert!(
            told.to_string().ends_with(" then run `mise trust`."),
            "{told}"
        );
        assert!(!told.to_string().contains("pa55word"), "{told}");
        assert_eq!(told.next, None, "{told}");
    }
}
