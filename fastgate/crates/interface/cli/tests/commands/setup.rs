//! `fastgate setup` with no terminal, under a coding agent, with `--yes` and with `--json`: none
//! of them asks, and none writes a setting the person did not change.

use crate::common::{Sample, code, stdout, write_script};
use fastgate_base::starter::Starter;

/// Whether an agent runs these tests. The nearest agent among the processes above decides, and
/// the program the tests start has the same ones above it, so it is not asked either way.
fn under_an_agent() -> bool {
    matches!(Starter::of_this_process(), Starter::Agent { .. })
}

#[test]
fn an_agent_is_never_asked_and_gets_its_next_steps() {
    let s = Sample::without_home();
    let agent = s.home.path().join("claude");
    write_script(&agent, "#!/bin/sh\n\"$@\"\nexit $?\n");
    let ours = s.kept_command();
    // Every fixture writes settings, and this home has none.
    let home = s.home.path().join("fastgate");
    for settings in ["fastgate.toml", "fastgate.yaml"] {
        let _ = std::fs::remove_file(home.join(settings));
    }
    let mut command = std::process::Command::new(&agent);
    command.arg(ours.get_program()).args(["setup", "--welcome"]);
    for (name, value) in ours.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let out = command.output().expect("the agent runs");
    assert_eq!(code(&out), 0, "{}", crate::common::stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("is installed: "), "{text}");
    assert!(
        text.contains("Claude Code started setup, so it asked nothing"),
        "{text}"
    );
    assert!(text.contains("Next steps:\n1. "), "{text}");
    assert!(text.contains("`fastgate init`"), "{text}");
    assert!(
        home.join("fastgate.yaml").exists(),
        "--welcome makes the home"
    );
}

#[test]
fn with_no_terminal_it_asks_nothing_changes_nothing_and_says_how_to_run_it() {
    let s = Sample::without_home();
    let out = s.run(&["setup"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    if under_an_agent() {
        assert!(
            text.contains("started setup, so it asked nothing"),
            "{text}"
        );
        return;
    }
    assert!(
        text.starts_with("fastgate setup: no terminal to ask on, so nothing was changed.\n"),
        "{text}"
    );
    let cores = text.lines().find(|l| l.starts_with("  reserve.cpu: "));
    assert!(
        cores.is_some_and(|l| l.ends_with("75%) (Cores tests may use)")),
        "a count of this machine's cores and its share: {text}"
    );
    assert!(
        text.contains("Run `fastgate setup` in a terminal"),
        "{text}"
    );
    assert!(text.contains("sids-plugin-marketplace"), "{text}");
    assert!(
        !s.home.path().join("fastgate").exists(),
        "the home is not made"
    );
}

#[test]
fn json_lists_every_choice_with_the_recommended_one_picked() {
    let s = Sample::without_home();
    let (doc, out) = s.json(&["setup"]);
    assert_eq!(code(&out), 0);
    let not_asked = if under_an_agent() {
        "agent"
    } else {
        "not-asked"
    };
    assert_eq!(doc["asked"], not_asked);
    let choices = doc["choices"].as_array().expect("choices");
    assert_eq!(choices[0]["key"], "theme");
    assert_eq!(choices[0]["picked"], "violet");
    let themes = choices[0]["options"].as_array().expect("options");
    assert!(themes.len() >= 6, "every theme the program has");
    for choice in choices {
        assert_eq!(choice["picked"], choice["recommended"], "{choice}");
        assert_eq!(choice["set"], serde_json::Value::Null, "{choice}");
        assert!(!choice["helps"].as_str().unwrap_or_default().is_empty());
    }
    assert_eq!(doc["written"], serde_json::json!([]));
    assert!(!s.home.path().join("fastgate").exists());
}

#[test]
fn yes_keeps_what_is_set_byte_for_byte_and_writes_no_default() {
    let s = Sample::without_home();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("home");
    let seeded = "# my notes\nreserve:\n  cpu: \"3\"\n";
    std::fs::write(root.join("fastgate.yaml"), seeded).expect("seed");
    let (doc, out) = s.json(&["setup", "--yes"]);
    assert_eq!(code(&out), 0, "{}", crate::common::stderr(&out));
    assert_eq!(doc["asked"], "yes");
    assert_eq!(doc["written"], serde_json::json!([]));
    let cpu = doc["choices"]
        .as_array()
        .expect("choices")
        .iter()
        .find(|c| c["key"] == "reserve.cpu")
        .expect("cpu")
        .clone();
    assert_eq!(cpu["set"], "3");
    // A machine with more than 3 cores offers, on its manual row, the cores left to tests.
    let picked = cpu["picked"].as_str().unwrap_or_default();
    let cores = fastgate_base::threads::own().map_or(0, std::num::NonZero::get);
    let used = cores.saturating_sub(3);
    let expected = match used {
        0 => "3 kept free (set now)".to_owned(),
        1 => "1 core".to_owned(),
        n => format!("{n} cores"),
    };
    assert_eq!(picked, expected, "{cpu}");
    assert_eq!(
        std::fs::read_to_string(root.join("fastgate.yaml")).expect("read"),
        seeded
    );
    assert!(
        !root.join("tui.toml").exists(),
        "the default theme is not written"
    );
}
