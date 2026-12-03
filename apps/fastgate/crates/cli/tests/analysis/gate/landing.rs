use super::{CONFIG, fixture, gate, gate_with_env, git, guard_off, statuses};
use std::fs;

const LANDING: [(&str, &str); 1] = [("CTL_MERGE", "1")];

#[test]
fn a_red_lint_does_not_keep_a_landing_from_running_the_suite() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/lint.py"), "value = 'bad'\n").unwrap();
    fs::write(root.join("fastgate.toml"), format!("{CONFIG}{TARGETS}")).unwrap();
    fs::write(root.join("untouched.txt"), "unchanged\n").unwrap();
    let doc = gate_with_env(&sample, &["--all"], 1, &LANDING);
    assert_eq!(statuses(&doc), ["failed", "not-run", "passed", "passed"]);
    assert!(root.join(".git/unaffected-ran").is_file(), "{doc}");
}

#[test]
fn a_native_gate_command_can_verify_its_own_queue_ancestor() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let command = [
        "bash",
        "-ec",
        r#"CTL_ROOT=$1
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-native.sh"
fg_gate_payload
test -n "$FG_GATE_PAYLOAD_SLICE"
touch .git/payload-verified"#,
        "payload",
        repo.to_str().unwrap(),
    ];
    let mut config = CONFIG.to_owned();
    config.push_str("\n[target.payload]\nrunner = \"command\"\n");
    config.push_str(&format!("command = {}\n", serde_json::json!(command)));
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let doc = gate_with_env(&sample, &["--all"], 0, &LANDING);
    assert!(
        sample.dir.path().join(".git/payload-verified").is_file(),
        "{doc}"
    );
}

#[test]
fn a_landing_runs_unaffected_tests_and_preserves_the_hook_comparison() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!("{HOOK}\n{CONFIG}{TARGETS}");
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("untouched.txt"), "unchanged\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "configure landing targets"]);
    fs::write(root.join("app/a.ts"), "export const value = 2;\n").unwrap();
    git(root, &["commit", "-qam", "change the app"]);

    let args = ["--delta", "HEAD~1"];
    let branch = gate(&sample, &args, 0);
    assert!(!root.join(".git/unaffected-ran").exists());
    let landing = gate_with_env(&sample, &args, 0, &LANDING);
    assert!(root.join(".git/unaffected-ran").is_file(), "{landing}");
    assert_eq!(landing["base"], branch["base"]);
    let base = landing["base"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(root.join(".git/landing-hook")).unwrap(),
        format!("delta\n{base}\n")
    );
    for note in landing["rungs"][2]["details"]["cache"].as_array().unwrap() {
        assert_eq!(note["decision"], "bypassed", "{landing}");
    }
}

#[test]
fn a_failed_landing_part_does_not_skip_the_part_after_it() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!("[defaults]\nfail_fast = true\n{CONFIG}{PARTS}");
    fs::write(root.join("fastgate.toml"), config).unwrap();

    let doc = gate_with_env(&sample, &["--all"], 1, &LANDING);
    assert_eq!(statuses(&doc), ["passed", "passed", "failed", "not-run"]);
    assert!(root.join(".git/later-part-ran").is_file(), "{doc}");
    assert_eq!(doc["rungs"][2]["details"]["cases"]["not_run"], 0, "{doc}");
}

const HOOK: &str = r#"
gate-check = ["sh", "-ec", '''printf '%s\n%s\n' "$FASTGATE_GATE_MODE" "$FASTGATE_GATE_BASE" > .git/landing-hook''']
"#;

const TARGETS: &str = r#"
[target.unaffected]
runner = "command"
command = ["touch", ".git/unaffected-ran"]
selection = "affected"
owns = ["untouched.txt"]

[target.manual]
runner = "command"
command = ["false"]
selection = "opt-in"
"#;

const PARTS: &str = r#"
[target.ordered]
runner = "parts"
parts = ["broken", "later"]

[target.broken]
runner = "command"
command = ["false"]
selection = "opt-in"

[target.later]
runner = "command"
command = ["touch", ".git/later-part-ran"]
selection = "opt-in"
"#;
