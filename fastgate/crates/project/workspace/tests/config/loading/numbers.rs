//! The old `threads` numbers, each read as the word that took its place.

use crate::config::common::*;
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{FlagValue, Loaded, load};

const TARGETS: &str = "\
[boundary.lane]
paths = ['**']
[target.suite]
boundary = 'lane'
runner = 'pytest'
[target.cmd]
boundary = 'lane'
runner = 'command'
command = ['true']
[boundary.other]
paths = ['other/**']
[target.lint]
boundary = 'other'
runner = 'ruff'
rung = 'lint'
version = '0.14.0'
paths = ['.']
";

fn loaded(project: &str) -> Loaded {
    let setup = Setup::new(&[("fastgate.toml", project)], &[]);
    setup.load(&[], &[]).expect("loads")
}

fn parallel(loaded: &Loaded, target: &str) -> bool {
    match loaded.config.runs.get(target) {
        Some(run) => run.kind.parallel(),
        None => loaded.config.checks[target].parallel,
    }
}

/// The warnings about old keys.
fn old(loaded: &Loaded) -> Vec<&Diagnostic> {
    let old = |warning: &&Diagnostic| warning.code.id == "FG2033";
    loaded.warnings.iter().filter(old).collect()
}

#[test]
fn an_old_number_is_read_as_the_word_it_became_wherever_it_stands() {
    let own = |target: &str, line: &str| {
        let head = format!("[target.{target}]\n");
        TARGETS.replace(&head, &format!("{head}{line}\n"))
    };
    let wide = |line: &str| format!("{line}\n{TARGETS}");
    for (text, target, reads) in [
        (own("suite", "threads = 8"), "suite", true),
        (own("suite", "threads = 1"), "suite", false),
        (own("cmd", "threads = 8"), "cmd", true),
        (own("cmd", "threads = 1"), "cmd", false),
        (wide("test.threads = 1"), "suite", false),
        (wide("python.test.threads = 1"), "suite", false),
        (wide("python.threads = 1"), "lint", false),
        (wide("lint.threads = 3"), "lint", true),
        (wide("testing.threads = 1"), "suite", false),
        (
            TARGETS.replace("[boundary.lane]\n", "[boundary.lane]\nthreads = 1\n"),
            "suite",
            false,
        ),
    ] {
        let loaded = loaded(&text);
        assert_eq!(parallel(&loaded, target), reads, "{text}");
        assert!(!old(&loaded).is_empty(), "{text}");
    }
    // Any other value is refused at its line, and the warning says what the key became.
    for bad in ["0", "-1", "'4'"] {
        let text = own("suite", &format!("threads = {bad}"));
        let faults = Setup::new(&[("fastgate.toml", &text)], &[])
            .load(&[], &[])
            .expect_err(bad);
        let ids: Vec<_> = faults.iter().map(|fault| fault.code.id).collect();
        assert_eq!(ids, ["FG2011", "FG2033"], "{faults:#?}");
    }
}

/// A config may hold dozens of numbers in several files, and its reader needs to hear it once.
#[test]
fn one_warning_speaks_for_every_number_of_a_run() {
    let project = TARGETS.replace("runner = 'pytest'\n", "runner = 'pytest'\nthreads = 8\n");
    let project = format!("[test]\nthreads = 4\n[rust]\nthreads = 2\n{project}");
    let setup = Setup::new(
        &[
            ("fastgate.toml", &project),
            ("fastgate.local.toml", "[lint]\nthreads = 1\n"),
            ("fastgate.extra.json", r#"{"go": {"threads": 2}}"#),
        ],
        &[("fastgate.toml", "[format]\nthreads = 3\n")],
    );
    let mut options = setup.options(&[], &[]);
    options.flags = vec![FlagValue::set("target.cmd.threads=2")];
    let loaded = load(&options).expect("loads");
    let warnings = old(&loaded);
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    let warning = warnings[0];
    assert!(warning.cause.contains("in 7 places"), "{}", warning.cause);
    let next = warning.next.as_deref().or(warning.code.next);
    assert_eq!(next, Some("fastgate config migrate"));
    for by_hand in ["config migrate --global", "fastgate.extra.json", "`--set`"] {
        let told = warning.notes.iter().any(|note| note.contains(by_hand));
        assert!(told, "{by_hand}: {:?}", warning.notes);
    }
    let none = TARGETS.replace(
        "runner = 'pytest'\n",
        "runner = 'pytest'\nparallel = false\n",
    );
    let loaded = self::loaded(&none);
    assert!(old(&loaded).is_empty(), "today's word needs no warning");
}

#[test]
fn a_number_beside_the_word_is_a_key_set_twice() {
    let twice = "runner = 'pytest'\nthreads = 8\nparallel = true\n";
    let text = TARGETS.replace("runner = 'pytest'\n", twice);
    let faults = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect_err("twice");
    assert_eq!((faults.len(), faults[0].code.id), (1, "FG2034"));

    // An older fastgate on the machine needs the old name, so the machine's own file may hold both.
    let both = |number: u32| format!("[test]\nthreads = {number}\nparallel = false\n");
    let global = |text: &str| {
        let setup = Setup::new(&[("fastgate.toml", TARGETS)], &[("fastgate.toml", text)]);
        setup.load(&[], &[])
    };
    let loaded = global(&both(1)).expect("the two agree");
    assert!(!parallel(&loaded, "suite"));
    assert_eq!(
        global(&both(4)).expect_err("they differ")[0].code.id,
        "FG2034"
    );
}

#[test]
fn explain_takes_the_old_name_and_shows_the_word_with_the_number_behind_it() {
    let text = TARGETS.replace("runner = 'pytest'\n", "runner = 'pytest'\nthreads = 1\n");
    let loaded = loaded(&text);
    for key in [
        "threads",
        "parallel",
        "target.suite.threads",
        "test.threads",
    ] {
        let told = explain_target(&loaded, "suite", key).expect(key);
        assert_eq!(told.value, Some(serde_json::json!(false)), "{key}");
        assert!(told.in_pass_key, "{key}");
    }
    let usual = explain_target(&self::loaded(TARGETS), "suite", "parallel").expect("explains");
    assert_eq!(usual.value, Some(serde_json::json!(true)));
}

/// What a pass was stored under must not change for a config that never had a number.
#[test]
fn only_a_word_that_changes_something_is_in_the_settings_of_a_pass() {
    let said = |target: &str, line: &str| {
        let head = format!("[target.{target}]\n");
        let with_line = format!("{head}{line}\n");
        let loaded = loaded(&TARGETS.replace(&head, &with_line));
        serde_json::to_value(loaded.config.runs[target].settings.run).expect("JSON")
    };
    for (target, usual, other) in [("suite", true, false), ("cmd", false, true)] {
        let plain = said(target, "");
        assert!(plain.get("parallel").is_none(), "{plain}");
        assert_eq!(said(target, &format!("parallel = {usual}")), plain);
        let changed = said(target, &format!("parallel = {other}"));
        assert_eq!(changed["parallel"], serde_json::json!(other));
        // So a migration of the numbers changes no pass's settings either.
        assert_eq!(
            said(target, if usual { "threads = 8" } else { "threads = 1" }),
            plain
        );
        assert_eq!(
            said(target, if other { "threads = 8" } else { "threads = 1" }),
            changed
        );
    }
}

/// A command that names the variable with its number of threads can use several. A word of the
/// config still decides, because the script alone knows better.
#[test]
fn a_command_that_names_its_threads_needs_no_word() {
    let command = |rest: &str| TARGETS.replace("command = ['true']\n", &format!("{rest}\n"));
    let shell = "command = ['sh', '-c', 'make -j\"$FASTGATE_LEASE_THREADS\"']";
    for (rest, reads) in [
        ("command = ['true']", false),
        (shell, true),
        (
            "command = ['make']\nenv = {MAKEFLAGS = '-j$FASTGATE_LEASE_THREADS'}",
            true,
        ),
        (
            "command = ['make']\nwrap = ['sh', '-c', 'x \"$FASTGATE_LEASE_THREADS\"']",
            true,
        ),
        (&format!("{shell}\nparallel = false"), false),
    ] {
        let loaded = loaded(&command(rest));
        assert_eq!(parallel(&loaded, "cmd"), reads, "{rest}");
        let told = explain_target(&loaded, "cmd", "parallel").expect("a setting of the target");
        assert_eq!(told.value, Some(reads.into()), "{rest}");
        // A pass is not stored under what fastgate found out by itself.
        let stored = loaded.config.runs["cmd"].settings.run.parallel;
        assert_eq!(stored, rest.contains("parallel").then_some(false), "{rest}");
    }
}
