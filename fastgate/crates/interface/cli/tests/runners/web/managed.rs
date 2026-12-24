//! A version manager starts Bun. A pass names the Bun that its tests ran with, so the key asks it as
//! the runner starts it, and a Bun that is not installed yet is installed before the key is made.

use super::{Project, TOOL};
use crate::common::interrupt::interrupt_when;
use crate::common::{code, commit, write, write_script};
use serde_json::Value;
use std::path::Path;

const REPORT: &str = r#"<testsuites tests="1"><testsuite name="a.test.ts" file="a.test.ts" tests="1"><testcase name="adds" classname="" time="0.1" file="a.test.ts"/></testsuite></testsuites>"#;

/// A committed project whose `bun` runs `before` first, with its own folder in `$dir`.
pub(super) fn managed(before: &str) -> Project {
    let project = Project::new("runner = 'bun'");
    write(project.bin.path(), "report", REPORT);
    project.ends(0, "a.test.ts:\n(pass) adds\n");
    let head = "dir=$(dirname \"$0\")\n";
    let script = TOOL.replacen(head, &format!("{head}{before}\n"), 1);
    write_script(&project.bin.path().join("bun"), &script);
    commit(project.sample.dir.path(), "web");
    project
}

fn runs(project: &Project, state: &str) -> Value {
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc:#}");
    doc
}

fn installs(bin: &Path) -> usize {
    let log = std::fs::read_to_string(bin.join("installs"));
    log.unwrap_or_default().lines().count()
}

/// Mise starts nothing from a config file that nobody trusted, but for `CI=true`, which the runner
/// sets for every Bun.
#[test]
fn a_bun_that_starts_only_as_the_runner_starts_it_keeps_its_pass() {
    let project = managed("test \"$CI\" = true || { echo 'not trusted' >&2; exit 1; }");
    let doc = runs(&project, "fresh");
    assert!(!doc.to_string().contains("FG4026"), "{doc:#}");
    runs(&project, "reused");
}

const MISSING: &str = r#"if test ! -e "$dir/there"; then
  if test "$MISE_AUTO_INSTALL" = 0; then echo 'bun is not installed' >&2; exit 1; fi
  echo bun >> "$dir/installs"; touch "$dir/there"
fi"#;

#[test]
fn a_bun_that_is_not_installed_yet_is_installed_once_and_its_first_pass_is_stored() {
    let project = managed(MISSING);
    // These only look.
    for words in [&["plan", "web"][..], &["why", "web"], &["check"]] {
        let out = project.sample.kept_command().args(words).output();
        code(&out.expect("fastgate"));
        assert_eq!(installs(project.bin.path()), 0, "{words:?}");
    }
    let doc = runs(&project, "fresh");
    assert!(!doc.to_string().contains("FG4026"), "{doc:#}");
    assert_eq!(installs(project.bin.path()), 1);
    runs(&project, "reused");
    assert_eq!(installs(project.bin.path()), 1);
}

/// The run says once, for both targets, which tool gave no answer and what it said instead.
#[test]
fn a_bun_that_never_says_its_version_is_named_once() {
    let never = "test \"$*\" != --version || { echo \"${MISE_AUTO_INSTALL:-1}\" >> \"$dir/asked\"; echo 'no such tool' >&2; exit 1; }";
    let project = managed(never);
    let path = format!("{}:/usr/bin:/bin", project.bin.path().display());
    let target = |name| format!("[target.{name}]\nenv = {{ PATH = '{path}' }}\nrunner = 'bun'\n");
    let config = ["web", "other"].map(target).concat();
    project
        .sample
        .write("fastgate.toml", &crate::common::bounded(&config));
    commit(project.sample.dir.path(), "two targets");
    for (words, targets) in [(&[][..], 1), (&["other"], 2)] {
        let _ = std::fs::remove_file(project.bin.path().join("asked"));
        let (doc, exit) = project.run(words);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["targets"].as_array().map(Vec::len), Some(targets));
        for target in doc["targets"].as_array().expect("targets") {
            let why = target["cache"]["why"].as_str().unwrap_or_default();
            assert!(why.contains("`bun --version` did not succeed"), "{doc:#}");
        }
        let all = doc["diagnostics"].as_array().expect("diagnostics");
        let told: Vec<_> = all.iter().filter(|d| d["code"] == "FG4026").collect();
        assert_eq!(told.len(), 1, "{doc:#}");
        let cause = told[0]["cause"].as_str().expect("a cause");
        assert!(cause.contains("`bun --version`"), "{cause}");
        assert!(cause.contains("no such tool"), "{cause}");
        let asked = project.told("asked");
        let starts = asked.lines().filter(|line| *line == "1").count();
        assert_eq!(starts, 1, "{targets} targets: {asked}");
    }
    let out = project.sample.kept_command().args(["run"]).output();
    let text = crate::common::stdout(&out.expect("fastgate"));
    assert_eq!(
        text.matches("warning[FG4026]: `bun --version`").count(),
        1,
        "{text}"
    );
}

/// The tool that the `wrap` leads to is not installed. Only a start under the `wrap` installs it, and
/// what the `wrap` sets does not lead to it before.
#[test]
fn a_tool_that_only_the_wrap_installs_is_installed_once_and_its_first_pass_is_stored() {
    let project = managed(":");
    let bin = project.bin.path();
    let inner = bin.join("inner");
    let manager = "#!/bin/sh\ndir=$(dirname \"$0\")\n\
        if test ! -e \"$dir/inner\" && test \"$MISE_AUTO_INSTALL\" != 0; then\n\
        echo bun >> \"$dir/installs\"; mkdir \"$dir/inner\"; mv \"$dir/away\" \"$dir/inner/bun\"; fi\n\
        test ! -e \"$dir/inner\" || PATH=\"$dir/inner:$PATH\"\nexport PATH\nexec \"$@\"\n";
    write_script(&bin.join("manager"), manager);
    let script = std::fs::read_to_string(bin.join("bun")).expect("the stand-in");
    let script = script.replacen("$(dirname \"$0\")", &bin.display().to_string(), 1);
    write_script(&bin.join("away"), &script);
    std::fs::remove_file(bin.join("bun")).expect("not installed");
    let config = project.sample.dir.path().join("fastgate.toml");
    let text = crate::common::project_text(&config).expect("a config");
    let wrap = format!(
        "runner = 'bun'\nwrap = ['{}']",
        bin.join("manager").display()
    );
    let text = text.replace("runner = 'bun'", &wrap);
    project
        .sample
        .write("fastgate.toml", &crate::common::bounded(&text));
    commit(project.sample.dir.path(), "a wrap");
    let doc = runs(&project, "fresh");
    assert!(!doc.to_string().contains("FG4026"), "{doc:#}");
    assert!(inner.join("bun").exists());
    runs(&project, "reused");
    assert_eq!(installs(bin), 1);
}

/// A start that installs takes long. The run says what it waits for, and a stop of the run ends the
/// start with all that it started.
#[test]
fn a_run_says_what_it_waits_for_and_its_stop_ends_the_start() {
    let slow = MISSING.replace(
        "echo bun",
        "sleep 300 & echo $! > \"$dir/pid\"; wait; echo bun",
    );
    let project = managed(&slow);
    let waits =
        "waiting for a tool: `bun --version` is started once, because that may install a tool";
    let log = (project.sample.home.path()).join("fastgate/logs/now/run.log");
    let told = || std::fs::read_to_string(&log).unwrap_or_default();
    let mut command = project.sample.kept_command();
    command.args(["run", "web", "--json", "--log"]).arg(&log);
    let began = std::time::Instant::now();
    let out = interrupt_when(&mut command, || told().contains(waits));
    assert_eq!(code(&out), 130, "{}", told());
    assert!(began.elapsed() < std::time::Duration::from_secs(60));
    let pid = project.told("pid");
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
    assert!(stat.is_err(), "{stat:?}");
    assert_eq!(installs(project.bin.path()), 0);
}

/// Answers as Bun does until a file `silent` is there, and then never.
const SILENT: &str = r#"if test -e "$dir/silent" && test "$*" = --version; then
  echo >> "$dir/asked"; echo 'waits for a lock' >&2; exec sleep 300
fi"#;

/// Two targets, each with the line `more`, and a Bun that fell silent after both had passed.
fn silent(more: &str) -> Project {
    let project = managed(SILENT);
    let path = format!("{}:/usr/bin:/bin", project.bin.path().display());
    let target =
        |name| format!("[target.{name}]\nenv = {{ PATH = '{path}' }}\nrunner = 'bun'\n{more}\n");
    let config = ["web", "other"].map(target).concat();
    let sample = &project.sample;
    sample.write("fastgate.toml", &crate::common::bounded(&config));
    commit(sample.dir.path(), "two targets");
    let (doc, exit) = project.run(&["other"]);
    assert_eq!(exit, 0, "{doc:#}");
    write(project.bin.path(), "silent", "");
    project
}

/// The report of a green run of `names`, how often it asked for Bun's version, and how long it says
/// that it waited for that in all.
fn waited(project: &Project, names: &[&str]) -> (Value, usize, u64) {
    let _ = std::fs::remove_file(project.bin.path().join("asked"));
    let env = [crate::common::LIGHT_JOBS, ("FG_TEST_ASK_LIMIT_MS", "2000")];
    let (doc, out) = (project.sample).json_env(&[&["run"], names].concat(), &env);
    assert_eq!(code(&out), 0, "{doc:#}");
    let all = doc["diagnostics"].as_array().expect("diagnostics");
    let told: Vec<_> = all.iter().filter(|d| d["code"] == "FG4026").collect();
    let [told] = told[..] else {
        panic!("one warning: {doc:#}");
    };
    let cause = told["cause"].as_str().expect("a cause");
    for part in [
        "`bun --version`",
        "each run waits for it",
        "waits for a lock",
    ] {
        assert!(cause.contains(part), "{part}: {cause}");
    }
    let ms = told["waited_ms"].as_u64().expect("the time in all");
    let note = "= note: this run waited ";
    assert!(told["rendered"].to_string().contains(note), "{told:#}");
    let asked = project.told("asked").lines().count();
    (doc, asked, ms)
}

/// The starter of the run, its coordinator and each worker look at the targets.
#[test]
fn a_bun_that_never_answers_is_waited_for_once_in_a_run() {
    let project = silent("");
    for names in [&["web", "other"][..], &["web"]] {
        let (doc, asked, ms) = waited(&project, names);
        assert_eq!(asked, 1, "{names:?}: {doc:#}");
        assert!(ms >= 2000, "{ms}");
    }
}

/// The `wrap` is well. A Bun that runs too long is there, so nothing starts the `wrap` once more to
/// install it.
#[test]
fn a_bun_that_never_answers_under_a_wrap_is_not_installed() {
    // A question of fastgate starts no install.
    let told = "case \"$*\" in *inside*) test \"$MISE_AUTO_INSTALL\" = 0 || echo >> \"$dir/installs\" ;; esac";
    let manager = crate::common::manager::Manager::new(told);
    let project = silent(&manager.wrap());
    let (doc, asked, _) = waited(&project, &["web", "other"]);
    assert_eq!((asked, installs(manager.dir())), (1, 0), "{doc:#}");
}
