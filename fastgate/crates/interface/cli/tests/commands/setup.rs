//! `fastgate setup` with no terminal, with `--yes` and with `--json`: none of them asks, and none
//! writes a setting the person did not change.

use crate::common::{Sample, code, stdout};

#[test]
fn with_no_terminal_it_asks_nothing_changes_nothing_and_says_how_to_run_it() {
    let s = Sample::without_home();
    let out = s.run(&["setup"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("fastgate setup: no terminal to ask on, so nothing was changed.\n"),
        "{text}"
    );
    assert!(
        text.contains("  reserve.cpu: 25% (Cores kept free for everything else)\n"),
        "{text}"
    );
    assert!(
        text.contains("Run `fastgate setup` in a terminal"),
        "{text}"
    );
    assert!(text.contains("/plugin install fastgate"), "{text}");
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
    assert_eq!(doc["asked"], "not-asked");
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
    let seeded = "# my notes\n[reserve]\ncpu = \"3\"\n";
    std::fs::write(root.join("fastgate.toml"), seeded).expect("seed");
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
    assert_eq!(cpu["picked"], "3 (set now)");
    assert_eq!(
        std::fs::read_to_string(root.join("fastgate.toml")).expect("read"),
        seeded
    );
    assert!(
        !root.join("tui.toml").exists(),
        "the default theme is not written"
    );
}
