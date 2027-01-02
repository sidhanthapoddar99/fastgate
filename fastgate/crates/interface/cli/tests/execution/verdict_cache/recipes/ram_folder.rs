//! A recipe-only build uses an ordinary tool, with no Cargo options and no wrapper.
use crate::common::{Sample, commit, conforms, document, guard_off, has_swap, write};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

const APP: &str = "paths: [verify]\ncustom:\n  check: { type: test, run: [sh, verify], reads: [], recipes: [generate] }\n";
const RECIPE: &str = "
env:
  WORK: '{project}/build/work'
blocks:
  files:
    ram-folder: { variable: WORK }
    run: [sh, generate]
    cleanup: [sh, cleanup]
    reads: [input, generate, cleanup]
    writes: [published/result]
";

fn project() -> Sample {
    let sample = Sample::with_config(&[
        ("boundaries/app.yaml", APP),
        ("recipes/generate.yaml", RECIPE),
    ]);
    write(
        sample.home.path(),
        "fastgate/fastgate.yaml",
        "reserve: { disk-floor: 0KiB }\nram: { budget: 64MiB }\n",
    );
    let root = sample.dir.path();
    write(root, ".gitignore", "/build\n/published\n");
    write(root, "input", "one\n");
    write(
        root,
        "generate",
        r#"set -eu
echo "$WORK" >>.git/started
mkdir -p "$WORK" published
if grep -q fail input; then exit 7; fi
if grep -q grow input; then dd if=/dev/zero of="$WORK/large" bs=1024 count=128 2>/dev/null; fi
cp input "$WORK/working"
cp "$WORK/working" published/result
"#,
    );
    write(root, "cleanup", "echo \"$WORK\" >>.git/cleaned\n");
    write(
        root,
        "verify",
        "test -z \"${WORK:-}\" && cmp input published/result\n",
    );
    commit(root, "a disposable working folder");
    sample
}

fn run(sample: &Sample, exit: i32) -> Value {
    let output = sample
        .kept_command()
        .env("FG_TEST_COLD_MEMORY_MIB", "2048")
        .args(["run", "app.check", "--json"])
        .output()
        .unwrap();
    let (doc, code) = document(&output);
    assert_eq!(code, exit, "{doc}");
    doc
}

fn paths(sample: &Sample, which: &str) -> Vec<PathBuf> {
    let text = fs::read_to_string(sample.dir.path().join(".git").join(which)).unwrap();
    text.lines().map(PathBuf::from).collect()
}

fn location(doc: &Value) -> &Value {
    &doc["ram_cache"]["recipes"][0]
}

#[test]
fn the_step_and_cleanup_share_private_files_and_checks_keep_real_outputs() {
    if guard_off() || has_swap() {
        return;
    }
    let sample = project();
    let root = sample.dir.path();
    let first = run(&sample, 0);
    assert_eq!(location(&first)["placement"], "disk", "{first}");
    assert_eq!(paths(&sample, "started"), [root.join("build/work")]);
    let unchanged = run(&sample, 0);
    assert!(
        unchanged["steps"].as_array().unwrap().is_empty(),
        "{unchanged}"
    );
    write(root, "input", "two\n");
    let second = run(&sample, 0);
    assert_eq!(
        location(&second)["placement"],
        "ram",
        "{}",
        location(&second)
    );
    assert!(location(&second)["write_bytes"].as_u64() > Some(0));
    conforms(&sample, &["run"], &second);
    let records = paths(&sample, "started");
    assert_eq!(records, paths(&sample, "cleaned"));
    assert_eq!(records.len(), 2);
    assert!(!records[1].starts_with(root));
    assert!(records[1].join("working").is_file());
    assert_eq!(
        fs::read_to_string(root.join("build/work/working")).unwrap(),
        "one\n"
    );
    fs::remove_file(root.join("published/result")).unwrap();
    run(&sample, 0);
    assert_eq!(paths(&sample, "started")[2], records[1]);
    verify_clear(&sample, &records[1]);
}

fn verify_clear(sample: &Sample, working: &std::path::Path) {
    let root = sample.dir.path();
    let (clear, _) = sample.json(&["cache", "clear-ram"]);
    assert_eq!(clear["freed_bytes"], clear["recipes"]);
    assert_eq!(clear["rust"], 0);
    assert!(!working.exists());
    assert!(root.join("published/result").exists());
}

#[test]
fn a_genuine_tool_failure_stays_red_without_a_retry() {
    if guard_off() || has_swap() {
        return;
    }
    let sample = project();
    run(&sample, 0);
    write(sample.dir.path(), "input", "fail\n");
    let failed = run(&sample, 3);
    assert_eq!(
        location(&failed)["placement"],
        "ram",
        "{}",
        location(&failed)
    );
    assert!(!failed["diagnostics"].to_string().contains("FG8038"));
    assert_eq!(paths(&sample, "started").len(), 2);
}

#[test]
fn a_short_overrun_retries_once_on_the_original_disk_path() {
    if guard_off() || has_swap() {
        return;
    }
    let sample = project();
    run(&sample, 0);
    write(sample.dir.path(), "input", "grow\n");
    let again = run(&sample, 0);
    let paths = paths(&sample, "started");
    assert_eq!(paths.len(), 3, "{paths:?} {}", location(&again));
    assert_ne!(paths[0], paths[1]);
    assert_eq!(paths[0], paths[2]);
    assert!(
        again["diagnostics"].to_string().contains("FG8038"),
        "{again}"
    );
    assert_eq!(location(&again)["placement"], "disk");
}

#[test]
fn a_different_fallback_folder_needs_its_own_first_measurement() {
    if guard_off() || has_swap() {
        return;
    }
    let sample = project();
    run(&sample, 0);
    write(
        sample.dir.path(),
        ".fastgate/recipes/generate.yaml",
        &RECIPE.replace("build/work", "build/other"),
    );
    let new = run(&sample, 0);
    assert_eq!(location(&new)["placement"], "disk", "{new}");
    assert!(paths(&sample, "started")[1].ends_with("build/other"));
}

#[test]
fn the_machine_can_turn_the_cache_off_after_measurement() {
    let sample = project();
    run(&sample, 0);
    write(
        sample.home.path(),
        "fastgate/fastgate.yaml",
        "reserve: { disk-floor: 0KiB }\nram: { budget: 0GiB }\n",
    );
    write(sample.dir.path(), "input", "two\n");
    let doc = run(&sample, 0);
    assert_eq!(location(&doc)["placement"], "disk", "{doc}");
    let attempted = paths(&sample, "started");
    assert_eq!(attempted[0], attempted[1]);
}

#[test]
fn machine_status_counts_each_requested_folder_once_and_omits_a_kept_step() {
    if guard_off() || has_swap() {
        return;
    }
    let sample = project();
    run(&sample, 0);
    run(&sample, 0);
    write(sample.dir.path(), "input", "two\n");
    let warm = run(&sample, 0);
    let (doc, _) = sample.json(&["status", "--machine"]);
    conforms(&sample, &["status"], &doc);
    let commands = &doc["status"]["commands"];
    let day = &commands["recipe_cache"][0];
    assert_eq!(day["in_ram"], 1, "{day}");
    assert_eq!(day["on_disk"], 1, "{day}");
    assert_eq!(day["ram_bytes"], location(&warm)["write_bytes"]);
    assert_eq!(day["unknown"], 0);
    assert_eq!(commands["builds"], serde_json::json!([]));
}
