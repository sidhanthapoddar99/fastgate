//! What an edit writes, to the letter: everything that was not asked for stays as it stood.

use super::{Edit, Setting, edited, edited_at, value};
use crate::config::form::keys::home::Home;
use serde_json::{Value as Json, json};

/// `text` with `key` set, or taken out for `null`.
fn change(text: &str, key: &str, to: Json) -> String {
    let path: Vec<&str> = key.split('.').collect();
    let to = Some(&to).filter(|to| !to.is_null());
    let new = edited_at(text, &path, to).unwrap_or_else(|why| panic!("{why}\n{text}"));
    // A second time it finds what it wants, and changes nothing.
    assert_eq!(edited_at(&new, &path, to).as_ref(), Ok(&new));
    new
}

const MINE: &str = "\
# This computer
reserve:                 # for my editor
  # left free
  cpu: 25%               # a quarter
  memory: 8GiB
  # disk-floor: 5%

show-insights: true
ram: { budget: 4GiB }    # in memory
";

#[test]
fn a_value_changes_in_place_and_its_comment_keeps_its_column() {
    let new = change(MINE, "reserve.cpu", json!("8"));
    let line = "  cpu: \"8\"               # a quarter\n";
    assert_eq!(
        new,
        MINE.replace("  cpu: 25%               # a quarter\n", line)
    );
    let new = change(MINE, "show-insights", json!(false));
    assert_eq!(new, MINE.replace("insights: true", "insights: false"));
    let new = change(MINE, "ram.budget", json!("16GiB"));
    assert_eq!(new, MINE.replace("4GiB }", "16GiB }"));
}

#[test]
fn a_new_setting_goes_below_the_others_of_its_group_or_to_the_end() {
    let new = change(MINE, "reserve.priority", json!("low"));
    let line = "  memory: 8GiB\n";
    assert_eq!(new, MINE.replace(line, &format!("{line}  priority: low\n")));
    let new = change(MINE, "retention.cache-days", json!(14));
    assert_eq!(new, format!("{MINE}\nretention:\n  cache-days: 14\n"));
    let new = change(MINE, "check-updates", json!(false));
    assert_eq!(new, format!("{MINE}check-updates: false\n"));
    let new = change(MINE, "ram.more", json!(["a b", "c"]));
    assert_eq!(new, MINE.replace("4GiB }", "4GiB, more: [a b, c] }"));
    assert_eq!(change("a: {}\n", "a.b.c", json!(1)), "a: { b: { c: 1 } }\n");
}

/// The file of a new home has comments alone, and they stay above what is added.
#[test]
fn a_file_of_comments_takes_its_first_setting() {
    let text = "# reserve:\n#   cpu: 25%\n";
    assert_eq!(value(text, "reserve.cpu"), Ok(None));
    let new = change(text, "reserve.cpu", json!("50%"));
    assert_eq!(new, format!("{text}\nreserve:\n  cpu: 50%\n"));
    assert_eq!(change(&new, "reserve.cpu", Json::Null), text);
    assert_eq!(
        change("", "show-insights", json!(false)),
        "show-insights: false\n"
    );
}

#[test]
fn a_removal_takes_the_line_and_each_group_that_it_leaves_empty() {
    let new = change(MINE, "reserve.memory", Json::Null);
    assert_eq!(new, MINE.replace("  memory: 8GiB\n", ""));
    let new = change(MINE, "ram.budget", Json::Null);
    assert_eq!(
        new,
        MINE.replace("ram: { budget: 4GiB }    # in memory\n", "")
    );
    let text = "a: 1\n\nchecks:\n  # why\n  limit: 5m\n\nb: { c: 1, d: 2 }\n";
    let new = change(text, "checks.limit", Json::Null);
    assert_eq!(new, "a: 1\n\n  # why\n\nb: { c: 1, d: 2 }\n");
    assert_eq!(
        change("a:\n  a:\n    b: 1\n\nc: 1\n", "a.a.b", Json::Null),
        "c: 1\n"
    );
    assert_eq!(change(text, "b.c", Json::Null), text.replace("c: 1, ", ""));
    assert_eq!(change(text, "b.d", Json::Null), text.replace(", d: 2", ""));
    assert_eq!(change(text, "never.there", Json::Null), text);
}

#[test]
fn the_items_of_a_list_that_stay_keep_their_lines() {
    let text = "quiet:\n  - runtime-watch   # a Mac\n  # soon gone\n  - unowned-code\n  - ignored-read\nb: 1\n";
    let new = change(
        text,
        "quiet",
        json!(["new", "runtime-watch", "ignored-read", "last"]),
    );
    assert_eq!(
        new,
        "quiet:\n  - new\n  - runtime-watch   # a Mac\n  # soon gone\n  - ignored-read\n  - last\nb: 1\n"
    );
    let new = change("quiet:\n  - a\nb: 1\n", "quiet", json!([]));
    assert_eq!(new, "quiet: []\nb: 1\n");
    let new = change("paths: [a/**]  # mine\n", "paths", json!(["a/**", "*.rs"]));
    assert_eq!(new, "paths: [a/**, \"*.rs\"]  # mine\n");
}

#[test]
fn a_file_keeps_its_line_ends_and_its_letters() {
    let new = change("a: \"é\" # ü\r\nb: 1\r\n", "a", json!("x"));
    assert_eq!(new, "a: x   # ü\r\nb: 1\r\n");
    assert_eq!(
        change("ä: é\r\nb:\r\n  c: 1\r\n", "b.d", json!(2)),
        "ä: é\r\nb:\r\n  c: 1\r\n  d: 2\r\n"
    );
    assert_eq!(change("a: 1", "b", json!(2)), "a: 1\nb: 2\n");
}

/// What can't be changed safely names its line, and the caller has nothing to write.
#[test]
fn what_it_cannot_change_is_an_error_with_the_line() {
    let word = json!("new");
    let list = json!(["new"]);
    for (text, key, to, line, why) in [
        (
            "a: 1\nb: { c: 1,\n  d: 2 }\n",
            "b.e",
            &word,
            2,
            "several lines",
        ),
        ("a:\n  b: |\n    long\n", "a.b", &word, 2, "several lines"),
        ("a: one\n  two\n", "a", &word, 1, "several lines"),
        ("a:\nb: 1\n", "a", &word, 1, "there is none"),
        ("a: &x 1\nb: 2\n", "b", &word, 1, "anchor"),
        ("b: 2\na: *x\n", "b", &word, 2, ""),
        ("x: 1\na:\n  b: 1\n", "a", &word, 2, "settings of its own"),
        ("a: 1\n", "a.b", &word, 1, "holds no settings"),
        ("a: 1\n---\nb: 1\n", "a", &word, 2, "two YAML documents"),
        ("a: 1\nb: [\n", "a", &word, 3, ""),
        ("a: 1\n...\n", "c.d", &word, 1, "without the rest"),
        ("a:\n  - { b: 1 }\n  - c\n", "a", &list, 2, "plain words"),
        ("a: [b,\n  c]\n", "a", &list, 1, "several lines"),
    ] {
        let path: Vec<&str> = key.split('.').collect();
        let refused = edited_at(text, &path, Some(to)).expect_err(text);
        assert!(refused.why.contains(why), "{text}: {refused}");
        assert_eq!(refused.line, line, "{text}: {refused}");
        assert!(
            refused
                .to_string()
                .ends_with(&format!("; change line {line} by hand"))
        );
    }
}

/// Every setting that a person can pick in the home's file reads back through the file's own type.
#[test]
fn the_homes_file_reads_back_what_was_set() {
    let edits = [
        ("reserve.cpu", Setting::Text("8".into())),
        ("reserve.idle-cores", Setting::Text("lend".into())),
        ("show-insights", Setting::Flag(false)),
        ("retention.max-pass-bytes", Setting::Number(2 << 30)),
        ("ram.budget", Setting::Text("4GiB".into())),
        ("checks.case-limit", Setting::Text("30s".into())),
    ];
    let edits = edits.map(|(key, to)| Edit { key, to: Some(to) });
    let new = edited("# mine\n", &edits).expect("edited");
    for edit in &edits {
        assert_eq!(value(&new, edit.key), Ok(edit.to.clone()), "{new}");
    }
    let home: Home = crate::config::form::testing::read(&new);
    assert_eq!(home.reserve.cpu.value, "8");
    assert_eq!(home.show_insights.map(|on| on.value), Some(false));
    assert_eq!(home.retention.max_pass_bytes, 2 << 30);
    assert_eq!(
        home.ram.budget.map(|text| text.value).as_deref(),
        Some("4GiB")
    );
    assert_eq!(
        home.checks.case_limit.map(|text| text.value).as_deref(),
        Some("30s")
    );
}

#[test]
fn a_value_shows_as_yaml_writes_it() {
    assert_eq!(Setting::Text("25%".into()).to_string(), "25%");
    assert_eq!(Setting::Text("8".into()).to_string(), "\"8\"");
    assert_eq!(Setting::Flag(true).to_string(), "true");
    assert_eq!(Setting::Number(7).to_string(), "7");
}
