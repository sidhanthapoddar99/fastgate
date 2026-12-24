//! Preparation inputs must stay current until each consumer takes its own staged files.
use super::*;

#[test]
fn shared_preparation_runs_once_then_consumers_overlap() {
    let sample = Sample::new();
    let path = sample.dir.path().join("prepared.toml");
    common::write_project(&path, r#"
[step.setup]
command = ["sh", "-ec", 'echo prepared; echo "$FASTGATE_RUN_DIR" > stage-path; mkfifo .git/barrier .git/ack']
[step.first]
command = ["sh", "-ec", 'mkdir "$FASTGATE_RUN_DIR/data"; echo ready > "$FASTGATE_RUN_DIR/data/state"']
[target.read]
runner = "command"
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/data/state")" = ready; echo reader > "$FASTGATE_RUN_DIR/data/state"; read token < .git/barrier; echo ack > .git/ack; test "$(cat "$FASTGATE_RUN_DIR/data/state")" = reader']
needs = ["setup","first"]
timeout = "60s"
[target.write]
runner = "command"
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/data/state")" = ready; echo writer > "$FASTGATE_RUN_DIR/data/state"; echo passed > .git/barrier; read ack < .git/ack; test "$(cat "$FASTGATE_RUN_DIR/data/state")" = writer']
needs = ["setup","first"]
timeout = "60s"
"#).unwrap();
    let out = sample.run_env(
        &[
            "run",
            "--config",
            path.to_str().unwrap(),
            "--no-cache",
            "--json",
        ],
        &[common::FIXED_QUEUE],
    );
    let doc = common::assert_json_exit(&out, 0);
    assert_eq!(names(&doc, "steps"), ["setup", "first"]);
    assert_eq!(prepare_calls(&doc), 1);
    assert_eq!(doc["cases"]["passed"], 2);
    assert!(!doc.to_string().contains("FG6015"));
    let path = std::fs::read_to_string(sample.dir.path().join("stage-path")).unwrap();
    assert!(
        !std::path::Path::new(path.trim()).exists(),
        "shared stage survived retirement"
    );
}

fn guarded_stage(parts: bool) -> Sample {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['seed','prepare','check']\n[step.stage]\ncommand=['sh','prepare']\ninputs=['seed','prepare']\ntimeout='15s'\n",
    );
    for name in ["a", "b"] {
        if parts {
            text.push_str(&format!("[target.{name}]\nrunner='parts'\nparts=['leaf-{name}']\nneeds=['stage']\n[target.leaf-{name}]\nselection='opt-in'\n"));
        } else {
            text.push_str(&format!("[target.{name}]\nneeds=['stage']\n"));
        }
        text.push_str(&format!("runner='command'\ncommand=['sh','check','{name}']\ncache-inputs='declared'\nreads=['check','{name}']\n"));
        s.write(name, "original");
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write(
        "prepare",
        r#"set -e
cp seed "$FASTGATE_RUN_DIR/copy"
echo copied
if test -p .git/barrier && ! test -e .git/again; then touch .git/again; read token < .git/barrier; fi
"#,
    );
    s.write(
        "check",
        r#"cat "$1" >> ".git/ran-$1"
test "$(cat "$FASTGATE_RUN_DIR/copy")" = good
"#,
    );
    s.write("seed", "good");
    common::commit(s.dir.path(), "cacheable preparation");
    s
}

fn stage_edit(parts: bool) {
    let s = guarded_stage(parts);
    let root = s.dir.path();
    let barrier = root.join(".git/barrier");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&barrier)
            .status()
            .unwrap()
            .success()
    );
    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&barrier)
        .unwrap();
    let mut child = s
        .command()
        .env(common::FIXED_QUEUE.0, common::FIXED_QUEUE.1)
        .args(["run", "--json", "--cache", "--no-fail-fast"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/logs");
    super::super::graph_queue::await_prepare_log(&mut child, &runs, "stage", "copied")
        .expect("step staged seed");
    s.write("seed", "bad");
    std::io::Write::write_all(&mut release, b"go\n").unwrap();
    let first = child.wait_with_output().unwrap();
    std::fs::remove_file(barrier).unwrap();
    let retried = common::assert_json_exit(&first, 1);
    assert_eq!(retried["cases"]["failed"], 2, "{retried}");
    if !parts {
        assert_preparation(&s, &retried, "seed", "retried");
    }
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(
        code(&out),
        1,
        "stale pass: {doc} (first {:?})",
        first.status
    );
    assert_eq!(doc["cases"]["failed"], 2, "{doc}");
}

#[test]
fn shared_preparation_never_stores_an_edit_under_stale_bytes() {
    stage_edit(false);
}

#[test]
fn shared_preparation_covers_parent_steps_of_parts() {
    stage_edit(true);
}

#[test]
fn shared_preparation_keeps_a_hit_when_only_one_consumer_changes() {
    for parts in [false, true] {
        one_miss(parts);
    }
}

fn one_miss(parts: bool) {
    let s = guarded_stage(parts);
    let run = || {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
        assert!(out.status.success(), "{doc}");
        doc
    };
    let first = run();
    assert_eq!(names(&first, "steps"), ["stage"]);
    let warm = run();
    assert!(
        names(&warm, "steps").is_empty(),
        "unchanged parts={parts}: {warm}"
    );
    s.write("a", "changed");
    let next = run();
    assert_eq!(names(&next, "steps"), ["stage"]);
    let reused = |index: usize| {
        let target = &next["targets"][index];
        let row = if parts { &target["parts"][0] } else { target };
        !row["reused"].is_null()
    };
    assert!(!reused(0) && reused(1), "{next}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join(".git/ran-b")).unwrap(),
        "original"
    );
}

#[test]
fn shared_preparation_keeps_special_files_serial() {
    let s = Sample::new();
    common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.stage]
command = ["sh", "-ec", 'mkfifo "$FASTGATE_RUN_DIR/pipe"']
[target.a]
runner = "command"
command = ["sh", "-ec", 'test -p "$FASTGATE_RUN_DIR/pipe"']
needs = ["stage"]
[target.b]
runner = "command"
command = ["sh", "-ec", 'test -p "$FASTGATE_RUN_DIR/pipe"']
needs = ["stage"]
"#,
    )
    .unwrap();
    let (doc, out) = s.json_env(&["run", "--no-cache"], &[common::FIXED_QUEUE]);
    assert!(out.status.success(), "{doc}");
    assert!(
        doc["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["in_run_queue_reason"] == "serial"),
        "{doc}"
    );
    assert_eq!(names(&doc, "steps"), ["stage"]);
}

fn assert_preparation(s: &Sample, doc: &Value, changed: &str, action: &str) {
    let note = &common::target(doc, "a")["cache"]["preparation"];
    assert_eq!(note["step"], "stage", "{doc}");
    assert_eq!(note["outcome"], action, "{note}");
    assert!(
        note["paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == changed),
        "{note}"
    );
    assert!(
        note["remedy"].as_str().unwrap().contains("untouched"),
        "{note}"
    );
    let (why, out) = s.json(&["why", "a"]);
    assert_eq!(code(&out), 0, "{why}");
    assert_eq!(why["explanation"]["cache"]["preparation"], *note, "{why}");
}

fn changing(script: &str) -> Sample {
    let s = guarded_stage(false);
    s.write(".gitignore", "/seed\n/cache/\n");
    common::git(s.dir.path(), &["rm", "--cached", "seed"]);
    s.write("cache/nested/keep", "present");
    let config = s.dir.path().join("fastgate.toml");
    let body = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        config,
        body.replace(
            "inputs=['seed','prepare']",
            "inputs=['seed','prepare','cache']",
        ),
    )
    .unwrap();
    s.write("prepare", &format!(
        "set -e\ntest ! -e \"$FASTGATE_RUN_DIR/copy\"\necho attempt >> .git/attempts\n{script}\ncp seed \"$FASTGATE_RUN_DIR/copy\"\n"
    ));
    common::commit(s.dir.path(), "a shared setup that may change inputs");
    s
}

fn checked(s: &Sample, expected: i32) -> Value {
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), expected, "{doc}");
    let attempts = std::fs::read_to_string(s.dir.path().join(".git/attempts")).unwrap();
    assert_eq!(attempts.lines().count(), 2, "{doc}");
    doc
}

#[test]
fn shared_preparation_retries_an_edit_and_undo_in_a_clean_stage() {
    let s = changing(
        "if ! test -e .git/changed; then printf bad > seed; cat seed; printf good > seed; touch .git/changed; fi",
    );
    let doc = checked(&s, 0);
    assert_preparation(&s, &doc, "seed", "retried");
}

#[test]
fn shared_preparation_stores_the_stable_engine_and_skips_the_next_recipe() {
    let s = changing("if ! grep -q good seed; then printf good > seed; fi");
    s.write("seed", "stale");
    let doc = checked(&s, 0);
    assert_preparation(&s, &doc, "seed", "retried");
    let next = checked(&s, 0);
    assert!(names(&next, "steps").is_empty(), "{next}");
    for target in ["a", "b"] {
        assert!(!common::target(&next, target)["reused"].is_null(), "{next}");
    }
}

/// The consumers of a recipe that moved its own inputs in both attempts run, and store no pass.
fn starts_without_a_pass(s: &Sample, changed: &str) {
    let doc = checked(s, 0);
    assert_preparation(s, &doc, changed, "retried");
    for name in ["a", "b"] {
        assert!(s.dir.path().join(format!(".git/ran-{name}")).exists());
        let why = common::target(&doc, name)["cache"]["why"].to_string();
        assert!(why.contains("no pass can say"), "{doc}");
    }
    let (next, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{next}");
    assert_eq!(names(&next, "steps"), ["stage", "stage"], "{next}");
}

#[test]
fn shared_preparation_names_an_identical_replacement_on_both_attempts() {
    let s = changing("printf good > .git/next; mv .git/next seed");
    starts_without_a_pass(&s, "seed");
}

#[test]
fn shared_preparation_catches_create_read_delete_on_both_attempts() {
    let s =
        changing("echo temporary > cache/nested/new; cat cache/nested/new; rm cache/nested/new");
    starts_without_a_pass(&s, "cache/nested");
}

#[test]
fn shared_preparation_needs_no_input_declaration_to_retry() {
    let s = Sample::new();
    let mut config =
        String::from("[boundary.suite]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\n");
    for name in ["a", "b"] {
        config.push_str(&format!(
            "[target.{name}]\nboundary='suite'\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    s.write(".gitignore", "/generated/\n");
    s.write("check", "grep -q complete generated/file\n");
    s.write("prepare", "set -e\necho ran >> .git/attempts\nmkdir -p generated\nif ! test -f generated/file; then echo complete > generated/file; fi\n");
    common::commit(s.dir.path(), "generate an engine only when needed");
    let first = checked(&s, 0);
    assert_preparation(&s, &first, "generated/file", "retried");
    assert!(names(&checked(&s, 0), "steps").is_empty());
}

#[test]
fn shared_preparation_cannot_publish_when_the_second_attempt_restores_the_input() {
    let s = changing(
        "if test -e .git/repeat; then printf bad > seed; cat seed; fi\nprintf good > seed; touch .git/repeat",
    );
    starts_without_a_pass(&s, "seed");
}

#[test]
fn shared_preparation_cannot_use_two_failed_checkout_listings() {
    use std::os::unix::ffi::OsStrExt;
    let s = guarded_stage(false);
    let root = s.dir.path();
    std::fs::write(
        root.join(std::ffi::OsStr::from_bytes(b"invalid-\xff")),
        "entry",
    )
    .unwrap();
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG6025"), "{doc}");
    assert!(!root.join(".git/ran-a").exists() && !root.join(".git/ran-b").exists());
}

#[test]
fn shared_preparation_unions_distinct_and_shared_removals() {
    let s = Sample::new();
    let mut config = String::from(
        "[boundary.suite]\npaths=['prepare','check']\n[step.stage]\ncommand=['sh','prepare']\ninputs=['prepare']\n",
    );
    for name in ["a", "b"] {
        config.push_str(&format!("[target.{name}]\nboundary='suite'\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\nreads=['{name}/*.json','both/*.json']\n"));
        s.write(&format!("{name}/private.json"), "data");
    }
    s.write("both/shared.json", "data");
    s.write(".gitignore", "/both/\n/a/\n/b/\n");
    common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    s.write(
        "prepare",
        "echo ran >> .git/attempts\nrm -f a/private.json b/private.json both/shared.json\n",
    );
    s.write("check", "true\n");
    common::commit(s.dir.path(), "three shared preparation removals");
    let doc = checked(&s, 0);
    let note = &common::target(&doc, "a")["cache"]["preparation"];
    assert_eq!(note["removed"], 3, "{note}");
    assert_eq!(note["paths"], serde_json::json!([]), "{note}");
}

#[test]
fn shared_preparation_keeps_intentional_cache_opt_outs() {
    let s = Sample::new();
    let mut config =
        String::from("[boundary.suite]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\n");
    for (name, mode) in [("a", "never"), ("b", "auto")] {
        config.push_str(&format!("[target.{name}]\nboundary='suite'\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\ncache-inputs='{mode}'\n"));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    s.write("prepare", "touch \"$FASTGATE_RUN_DIR/ready\"\n");
    s.write("check", "test -f \"$FASTGATE_RUN_DIR/ready\"\n");
    common::commit(s.dir.path(), "only one consumer opts into reuse");
    for warm in [false, true] {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(names(&doc, "steps"), ["stage"]);
        assert!(common::target(&doc, "a")["reused"].is_null());
        assert_eq!(
            !common::target(&doc, "b")["reused"].is_null(),
            warm,
            "{doc}"
        );
    }
}

#[test]
fn shared_preparation_names_a_late_change_for_only_the_blocked_consumer() {
    let s = guarded_stage(false);
    // A FIFO makes these consumers run in series. Whichever one runs
    // first changes only its sibling's input after the recipe settled.
    s.write("prepare", r#"mkfifo "$FASTGATE_RUN_DIR/pipe""#);
    s.write(
        "check",
        r#"
other=$(printf %s "$1" | tr ab ba)
echo edited > "$other"
"#,
    );
    common::commit(s.dir.path(), "a change between consumers");
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{}", doc["diagnostics"]);
    let name = ["a", "b"]
        .into_iter()
        .find(|name| {
            std::fs::read_to_string(s.dir.path().join(name))
                .unwrap()
                .trim()
                == "edited"
        })
        .unwrap();
    let target = common::target(&doc, name);
    let note = &target["cache"]["preparation"];
    assert_eq!(note["paths"], serde_json::json!([name]), "{note}");
    assert_eq!(note["outcome"], "blocked");
    let errors = doc["diagnostics"].to_string();
    assert!(
        errors.contains("FG6025") && errors.contains(&format!("1 path, `{name}`")),
        "{doc}"
    );
    let peer = if name == "a" { "b" } else { "a" };
    let overlap = format!("Other targets active since preparation include `{peer}`");
    assert!(errors.contains(&overlap), "{errors}");
    assert!(
        note["remedy"].as_str().unwrap().contains(&overlap),
        "{note}"
    );
    assert!(!errors.contains(".fastignore"), "{errors}");
    let (why, out) = s.json(&["why", name]);
    assert_eq!(code(&out), 0, "{why}");
    assert_eq!(why["explanation"]["cache"]["preparation"], *note, "{why}");
}

/// Two consumers of one step, run one after the other because the step leaves a FIFO in the stage.
/// Each consumer writes a log file into `logs/`, which holds the tracked `logs/.gitignore` and
/// ignores every other entry. The step waits on `.git/barrier` once, when the test made it.
fn logging_stage() -> Sample {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\ninputs=['seed','prepare']\ntimeout='15s'\n",
    );
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nneeds=['stage']\nrunner='command'\ncommand=['sh','check','{name}']\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write(
        "prepare",
        r#"set -e
echo attempt >> .git/attempts
cp seed "$FASTGATE_RUN_DIR/copy"
mkfifo "$FASTGATE_RUN_DIR/pipe"
echo copied
if test -p .git/barrier && ! test -e .git/again; then touch .git/again; read token < .git/barrier; fi
"#,
    );
    s.write(
        "check",
        r#"date +%s%N > "logs/$1.log"
touch ".git/ran-$1"
test "$(cat "$FASTGATE_RUN_DIR/copy")" = good
"#,
    );
    s.write("seed", "good");
    s.write("logs/.gitignore", "*\n!.gitignore\n");
    common::commit(s.dir.path(), "a step whose consumers write logs");
    s
}

/// A consumer that makes a new folder Git ignores, such as a build folder, after the steps stops
/// the next consumer with FG6025. The refusal stays, and its message names the folder, the target
/// that may have made it, and the `.fastignore` line that stops counting it.
#[test]
fn a_new_ignored_folder_a_consumer_makes_gives_the_fastignore_hint() {
    let s = logging_stage();
    s.write(
        "check",
        r#"mkdir -p made && echo "$1" > "made/$1.out"
test "$(cat "$FASTGATE_RUN_DIR/copy")" = good
"#,
    );
    s.write(".gitignore", "/made/\n");
    common::commit(s.dir.path(), "consumers write a build folder");
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{}", doc["diagnostics"]);
    let blocked = ["a", "b"]
        .into_iter()
        .find(|name| common::target(&doc, name)["cache"]["preparation"]["outcome"] == "blocked")
        .expect("one consumer is blocked");
    let first = if blocked == "a" { "b" } else { "a" };
    let note = &common::target(&doc, blocked)["cache"]["preparation"];
    let made = format!("made/{first}.out");
    assert_eq!(note["paths"], serde_json::json!([made]), "{note}");
    let remedy = note["remedy"].as_str().unwrap();
    for part in [
        format!(
            "`made` is a new folder Git ignores, which `{first}`, active since preparation, may have made."
        ),
        "add `/made` to `.fastignore`".to_owned(),
        "add `!/made` to keep it counted".to_owned(),
    ] {
        assert!(remedy.contains(&part), "{part}: {remedy}");
    }
    assert!(!remedy.contains("concurrent writes"), "{remedy}");
    let errors = doc["diagnostics"].to_string();
    assert!(
        errors.contains("FG6025") && errors.contains("/made"),
        "{errors}"
    );
}

/// The step ran `attempts` times and both consumers ran after it.
fn both_ran(s: &Sample, doc: &Value, attempts: usize) {
    let root = s.dir.path();
    let made = std::fs::read_to_string(root.join(".git/attempts")).unwrap();
    assert_eq!(made.lines().count(), attempts, "{doc}");
    for name in ["a", "b"] {
        assert!(root.join(format!(".git/ran-{name}")).exists(), "{doc}");
    }
}

#[test]
fn a_new_ignored_file_beside_a_tracked_one_lets_the_next_consumer_start() {
    let s = logging_stage();
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), 0, "{doc}");
    both_ran(&s, &doc, 1);
    for name in ["a", "b"] {
        let note = &common::target(&doc, name)["cache"]["preparation"];
        assert!(note.is_null(), "{note}");
    }
}

/// Across the steps a folder's stamp still counts, because only it shows a counted file made and
/// removed meanwhile, and it cannot tell that from an ignored log. The steps run again, and the
/// consumers then start.
#[test]
fn a_new_ignored_file_written_while_the_steps_run_runs_them_again_and_the_consumers_start() {
    let s = logging_stage();
    let root = s.dir.path();
    let barrier = root.join(".git/barrier");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&barrier)
            .status()
            .unwrap()
            .success()
    );
    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&barrier)
        .unwrap();
    let mut child = s
        .command()
        .env(common::FIXED_QUEUE.0, common::FIXED_QUEUE.1)
        .args(["run", "--json", "--cache", "--no-fail-fast"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/logs");
    super::super::graph_queue::await_prepare_log(&mut child, &runs, "stage", "copied")
        .expect("the step staged its copy");
    s.write("logs/meanwhile.log", "another program's log");
    std::io::Write::write_all(&mut release, b"go\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let doc = common::assert_json_exit(&out, 0);
    both_ran(&s, &doc, 2);
    let note = &common::target(&doc, "a")["cache"]["preparation"];
    assert_eq!(note["outcome"], "retried", "{note}");
    assert_eq!(note["paths"], serde_json::json!(["logs"]), "{note}");
}

/// A target that names a container image the machine does not hold has no key by nature: it runs
/// every time and stores nothing. That is no evidence of a changed input, so it stops neither
/// itself nor a neighbour that needs the same steps.
#[test]
fn a_missing_container_image_stops_no_consumer_of_the_shared_steps() {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\ninputs=['seed','prepare']\n",
    );
    for (name, images) in [("a", "container-images=['absent:1']\n"), ("b", "")] {
        text.push_str(&format!(
            "[target.{name}]\nneeds=['stage']\nrunner='command'\ncommand=['sh','check']\n{images}"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write("prepare", "cp seed \"$FASTGATE_RUN_DIR/copy\"\n");
    s.write(
        "check",
        "test \"$(cat \"$FASTGATE_RUN_DIR/copy\")\" = good\n",
    );
    s.write("seed", "good");
    common::commit(s.dir.path(), "two consumers, one naming an image");
    // An engine that holds no image, so no container starts.
    let bin = tempfile::tempdir().unwrap();
    let docker = bin.path().join("docker");
    std::fs::write(
        &docker,
        "#!/bin/sh\necho \"no such image: $5\" >&2\nexit 1\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    for round in ["first", "second"] {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE, ("PATH", &path)]);
        assert_eq!(code(&out), 0, "{round}: {doc}");
        let a = common::target(&doc, "a");
        assert_eq!(a["status"], "passed", "{round}: {a}");
        assert!(
            a["cache"]["why"].to_string().contains("not all known"),
            "{round}: {a}"
        );
        let b = common::target(&doc, "b");
        assert_eq!(b["status"], "passed", "{round}: {b}");
        if round == "second" {
            assert_eq!(b["cache"]["state"], "reused", "{b}");
        }
    }
}

/// Bytecode an interpreter writes under a `**` read is no input: it is made from the source
/// beside it, which the read still counts, and Python never loads it without that source. So a
/// `.pyc` that a consumer of the steps writes while others wait stops no later consumer.
#[test]
fn bytecode_written_under_a_read_stops_no_later_consumer() {
    let s = Sample::new();
    let mut text = String::from(
        "[boundary.fixture]\npaths=['src/**']\n[step.stage]\ncommand=['sh','src/prepare']\ninputs=['src/seed','src/prepare']\n",
    );
    for (name, reads) in [
        ("maker", ""),
        ("a1", "reads=['app/**']\n"),
        ("z1", "reads=['app/**']\n"),
    ] {
        text.push_str(&format!(
            "[target.{name}]\nneeds=['stage']\nrunner='command'\ncommand=['sh','src/check','{name}']\nparallel=true\n{reads}"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write("src/prepare", "mkdir -p out && cp src/seed out/seed\n");
    s.write(
        "src/check",
        r#"if test "$1" = maker; then mkdir -p app/__pycache__ && echo code > app/__pycache__/mod.cpython-314.pyc; fi
echo "$1" >> .git/order
test "$(cat out/seed)" = good
"#,
    );
    s.write("src/seed", "good");
    s.write("app/mod.py", "V = 1\n");
    s.write(".gitignore", "out\n__pycache__/\n");
    s.write(".fastignore", "out\n");
    common::commit(s.dir.path(), "a consumer whose interpreter writes bytecode");
    let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
    let order = std::fs::read_to_string(s.dir.path().join(".git/order")).unwrap_or_default();
    assert_eq!(code(&out), 0, "{order}{}", doc["diagnostics"]);
    for name in ["maker", "a1", "z1"] {
        let target = common::target(&doc, name);
        assert_eq!(target["status"], "passed", "{order}{target}");
    }
}
