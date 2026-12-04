//! Inputs and cancellation that must stay bound to a tree-backed test attempt.

use super::{
    TARGET, assert_read_only_hit, guard_off, listing, run, sample, sealed_pass_keys, set_input,
    settle_inputs, store, target_hit, warm,
};
use crate::common::{
    code,
    interrupt::{active_store, interrupt_when_ready},
    stderr, stdout,
};
use serde_json::Value;
use std::{fs, os::unix::fs::symlink, path::Path, process::Stdio};

#[test]
fn an_early_tree_hit_keeps_origin_stdout_and_writes_the_named_log() {
    if guard_off() {
        return;
    }
    let s = sample(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", "printf '%s\\n' tt-retained-stdout"]
"#,
    );
    warm(&s);
    let peaks = s.home.path().join("fastgate/queue/v1/peaks");
    fs::rename(&peaks, peaks.with_file_name("saved-peaks")).unwrap();
    let named_log = s.views.path().join("named.log");
    settle_inputs(&s, &[]);
    let hit = assert_read_only_hit(
        &s,
        || run(&s, &["--log", named_log.to_str().unwrap()], &[], 0),
        target_hit,
    );
    assert!(
        !peaks.exists(),
        "an all-hit run recreated the queue's peaks"
    );
    assert_named_log(&hit, &named_log);
    let log = hit["targets"][0]["log"].as_str().unwrap();
    let contents =
        fs::read_to_string(log).unwrap_or_else(|why| panic!("read cached log {log}: {why}"));
    assert!(
        contents.lines().any(|line| line == "tt-retained-stdout"),
        "{contents}"
    );
}

fn assert_named_log(hit: &Value, path: &Path) {
    assert_eq!(hit["log"]["path"], path.to_str().unwrap(), "{hit}");
    assert!(
        !fs::read(path).unwrap().is_empty(),
        "the named log is empty"
    );
    let report_path = path.with_extension("report.json");
    assert_eq!(hit["log"]["report"], report_path.to_str().unwrap(), "{hit}");
    let report: Value = serde_json::from_slice(&fs::read(report_path).unwrap()).unwrap();
    assert!(target_hit(&report), "{report}");
    assert_eq!(report["width"], 0, "{report}");
}

#[test]
fn a_cold_companion_does_not_suppress_sampling_of_a_warm_tree_target() {
    if guard_off() {
        return;
    }
    let other = r#"[target.u]
runner = "command"
command = ["/bin/sh", "-c", 'read -r input < other.txt && test "$input" = other']
"#;
    let s = sample(&format!("{TARGET}\n{other}"));
    fs::write(s.dir.path().join("other.txt"), "other\n").unwrap();
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "10000")];
    for _ in 0..2 {
        settle_inputs(&s, &[]);
        let prime = run(&s, &[], &env, 0);
        assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    }
    assert_eq!(sealed_pass_keys(&s, &store(&s).unwrap()).len(), 1);
    settle_inputs(&s, &[]);
    let mixed = run(&s, &["u"], &env, 0);
    let notes = mixed["cache"].as_array().unwrap();
    let warm = notes.iter().find(|note| note["target"] == "t").unwrap();
    let cold = notes.iter().find(|note| note["target"] == "u").unwrap();
    assert_eq!(warm["decision"], "miss", "{mixed}");
    assert!(warm["why"].as_str().unwrap().contains("sampled"), "{mixed}");
    assert_eq!(cold["decision"], "miss", "{mixed}");
    assert!(
        !cold["why"].as_str().unwrap().contains("sampled"),
        "{mixed}"
    );
}

#[test]
fn sampling_spelling_read_by_a_target_changes_its_tree_key() {
    if guard_off() {
        return;
    }
    let s = sample(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test "$FASTGATE_CACHE_SAMPLE_BPS" = 0']
"#,
    );
    warm(&s);
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "000")];
    let check = run(&s, &["--no-cache"], &env, 1);
    assert_eq!(check["targets"][0]["status"], "failed", "{check}");
    let changed = run(&s, &[], &env, 1);
    assert_ne!(changed["cache"][0]["decision"], "hit", "{changed}");
    assert_eq!(changed["targets"][0]["status"], "failed", "{changed}");
}

#[test]
fn metadata_only_symlink_questions_do_not_persist_secret_path_bytes() {
    if guard_off() {
        return;
    }
    const TOKEN: &str = "tt-synthetic-leak-marker-a07ca4780bf5";
    let s = sample(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", "test -f alias"]
"#,
    );
    let name = format!("private-{TOKEN}.txt");
    let root = s.dir.path();
    fs::write(root.join(&name), "fixture\n").unwrap();
    symlink(name, root.join("alias")).unwrap();
    settle_inputs(&s, &[]);
    let env = [("TT_TEST_TOKEN", TOKEN)];
    for _ in 0..2 {
        let doc = run(&s, &[], &env, 0);
        assert_no_marker(doc["cache"].to_string().as_bytes(), TOKEN);
        let directory = Path::new(doc["run_dir"].as_str().unwrap());
        assert_no_marker(&fs::read(directory.join("cache.json")).unwrap(), TOKEN);
    }
    if let Some(tree) = store(&s) {
        for path in listing(tree.path()).into_keys() {
            assert_no_marker(path.as_os_str().as_encoded_bytes(), TOKEN);
            if fs::symlink_metadata(&path).unwrap().is_file() {
                assert_no_marker(&fs::read(path).unwrap(), TOKEN);
            }
        }
    }
}

fn assert_no_marker(bytes: &[u8], marker: &str) {
    assert!(
        !bytes
            .windows(marker.len())
            .any(|part| part == marker.as_bytes()),
        "cache or tree evidence retained the synthetic environment token"
    );
}

#[test]
fn cancelled_and_retired_tree_attempts_do_not_block_reuse() {
    if guard_off() {
        return;
    }
    let s = sample(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", '''
read -r input < input.txt || exit 1
if test "$input" = blocked; then
    : > workload-ready || exit 2
    exec /bin/sleep 45
fi
''']
"#,
    );
    let ready = s.dir.path().join("workload-ready");
    set_input(&s, "blocked\n");
    settle_inputs(&s, &[]);
    let output = interrupt_when_ready(
        s.command()
            .args(["run", "--cache", "t", "--json"])
            .env("PATH", "/usr/bin:/bin")
            .env("FASTGATE_CACHE_SAMPLE_BPS", "0")
            .stderr(Stdio::piped()),
        &ready,
    );
    assert_eq!(
        code(&output),
        130,
        "{}\n{}",
        stdout(&output),
        stderr(&output)
    );
    let queue = active_store(&s.runtime().join("fastgate/queue"))
        .scan()
        .unwrap();
    assert!(
        queue.leases.is_empty() && queue.damaged.is_empty(),
        "fixture queue did not retire cleanly"
    );
    let tree = store(&s).expect("the cancelled command began a tree attempt");
    assert_cancelled_attempt_ended(&tree);

    fs::remove_file(ready).unwrap();
    set_input(&s, "A\n");
    warm(&s);
}

fn assert_cancelled_attempt_ended(tree: &fastgate_passes::Store) {
    let pending = tree
        .path()
        .join(format!("gen-{}/pending", tree.generation()));
    let marks = listing(&pending);
    let began: Vec<_> = marks
        .keys()
        .filter(|path| path.extension().is_some_and(|ext| ext == "begin"))
        .collect();
    assert_eq!(
        began.len(),
        1,
        "the command should have begun one tree attempt"
    );
    assert!(
        marks.contains_key(&began[0].with_extension("end")),
        "the cancelled attempt has no end mark"
    );
    assert!(
        tree.segments().unwrap().is_empty(),
        "the cancelled attempt published a segment"
    );
}
