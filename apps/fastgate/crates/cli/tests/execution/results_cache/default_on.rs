//! Reuse is on by default for `fastgate run`: no flag turns it on for a target that declares its
//! inputs, `--cache` also traces a target that does not, and `--no-cache` leaves every store
//! alone, the automatic prune included.

use crate::common::{LIGHT_JOBS, Sample, code, fixture::DISK_RESERVE, guard_off, stdout};
use fastgate_home::{CacheShare, Home, Located, ProjectId, Source};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::SystemTime;

const GUARD_OFF: &str = "reuse needs the memory guard, and FASTGATE_GUARD is off";
const UNTRACED: &str = "the target declares no cache-inputs, so its pass needs a traced run, \
     which only --cache or deterministic-apart-from-traced-inputs asks for";

fn guarded() -> [(&'static str, &'static str); 3] {
    [
        ("FASTGATE_GUARD", "required"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        LIGHT_JOBS,
    ]
}

#[test]
fn a_target_with_declared_inputs_reuses_its_pass_with_no_flag() {
    if guard_off() {
        return;
    }
    let fixture = Sample::new();
    fs::write(
        fixture.dir.path().join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\ncache-inputs = \"declared\"\n",
    )
    .unwrap();
    for expected in ["miss", "hit"] {
        let (doc, out) = fixture.json_env(&["run", "t"], &guarded());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], expected, "{doc}");
    }
}

// Reuse traces with strace. A machine without it must fail here, never pass, so only the
// guard, which every guarded test needs, can skip this test.
#[test]
fn a_target_with_no_declared_inputs_is_traced_and_reused_only_on_request() {
    if guard_off() {
        return;
    }
    let fixture = Sample::new();
    for (flags, expected) in [
        (&[][..], "unkeyable"),
        (&["--cache"][..], "miss"),
        (&["--cache"][..], "hit"),
        (&[][..], "unkeyable"),
    ] {
        let (doc, out) = fixture.json_env(&[&["run", "t"][..], flags].concat(), &guarded());
        assert_eq!(code(&out), 0, "{flags:?}: {doc}");
        assert_eq!(doc["cache"][0]["decision"], expected, "{flags:?}: {doc}");
        if flags.is_empty() {
            assert_eq!(doc["cache"][0]["why"], UNTRACED, "{doc}");
        }
    }
}

#[test]
fn with_the_guard_off_every_note_names_the_guard() {
    let s = Sample::new();
    let env = [("FASTGATE_GUARD", "off")];
    let (plain, out) = s.json_env(&["run", "t"], &env);
    assert_eq!(code(&out), 0, "{plain}");
    let (flagged, out) = s.json_env(&["run", "t", "--cache"], &env);
    assert_eq!(code(&out), 0, "{flagged}");
    assert_eq!(plain["cache"], flagged["cache"]);
    assert_eq!(plain["cache"][0]["why"], GUARD_OFF, "{plain}");
}

// A queue job cannot know why its coordinator planned no reuse, so the coordinator's note must
// replace the job's on the one-target path as well as on the many-target path.
#[test]
fn a_shared_checkout_and_a_warm_comparison_name_why_nothing_is_reused() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    fs::write(
        s.dir.path().join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\n[target.u]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .unwrap();
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(s.dir.path().join(".git/ctl-gate.lock"))
        .unwrap();
    lock.lock_shared().unwrap();
    let busy = "another process holds this checkout, so reuse could not lock it";
    for targets in [&["t"][..], &["t", "u"][..]] {
        let args = [&["run", "--cache"][..], targets].concat();
        let (doc, out) = s.json_env(&args, &[LIGHT_JOBS]);
        assert_eq!(code(&out), 0, "{doc}");
        for note in doc["cache"].as_array().unwrap() {
            assert_eq!(note["why"], busy, "{doc}");
        }
        assert_eq!(
            doc["cache"].as_array().unwrap().len(),
            targets.len(),
            "{doc}"
        );
    }
    drop(lock);
    let (doc, out) = s.json_env(&["run", "t", "--verify-warm-tools"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(
        doc["cache"][0]["why"], "--verify-warm-tools compares fresh runs, so reuse is off",
        "{doc}"
    );
}

// A run that may reuse takes its checkout exclusively to look its passes up. While another
// process that this run does not run inside holds the checkout exclusively, the run waits for it
// rather than refusing, and then runs as it would have alone. The holder gives up after a minute,
// so the test cannot hang.
#[test]
fn a_run_waits_for_another_process_that_holds_the_checkout() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    let marks = tempfile::tempdir().unwrap();
    let release = marks.path().join("release");
    let mut holder = std::process::Command::new("flock")
        .arg("-x")
        .arg(s.dir.path().join(".git/ctl-gate.lock"))
        .args([
            "sh",
            "-c",
            r#"echo held; i=0; while [ ! -e "$0" ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i+1)); done"#,
        ])
        .arg(&release)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(holder.stdout.take().unwrap()),
        &mut said,
    )
    .unwrap();
    assert_eq!(said, "held\n");
    let mut run = start_run(&s, "t");
    let lines = stderr_lines(run.stderr.take().unwrap());
    let waited = lines
        .iter()
        .any(|line| line.contains("another run holds this checkout; waiting for it to end"));
    fs::write(&release, []).unwrap();
    assert!(holder.wait().unwrap().success());
    let run = run.wait_with_output().unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(code(&run), 0, "{doc}");
    assert!(waited, "the run never said it waits: {lines:?}");
    assert_eq!(doc["cache"][0]["decision"], "miss", "{doc}");
}

fn start_run(sample: &Sample, target: &str) -> std::process::Child {
    sample
        .command()
        .args(["run", target, "--cache", "--json"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The lines a run writes on stderr up to the one that says it waits, read on a thread that
/// then drains the rest, so the run never blocks on a full pipe.
fn stderr_lines(stderr: std::process::ChildStderr) -> Vec<String> {
    use std::io::BufRead;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let _ = send.send(line);
        }
    });
    let mut lines = Vec::new();
    for line in receive {
        let waiting = line.contains("waiting for it to end");
        lines.push(line);
        if waiting {
            break;
        }
    }
    lines
}

// The trace of this Python command cannot be completed. Its target declares no inputs, so it
// must never fall back to a declared key, which covers tracked files only: the ignored file it
// reads would then change under a reused pass.
#[test]
fn an_undeclared_target_whose_trace_is_incomplete_is_never_reused() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    let root = s.dir.path();
    fs::write(root.join(".gitignore"), "data.txt\n").unwrap();
    fs::write(root.join("data.txt"), "ok\n").unwrap();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.data]
runner = "command"
command = ["/usr/bin/python3", "-I", "-S", "-c", 'assert open("data.txt").read().strip() == "ok"']
"#,
    )
    .unwrap();
    crate::common::git(root, &["add", ".gitignore", "fastgate.toml"]);
    crate::common::git(root, &["commit", "-qm", "ignored input"]);
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "0"), LIGHT_JOBS];
    let (first, out) = s.json_env(&["run", "data", "--cache"], &env);
    assert_eq!(code(&out), 0, "{first}");
    let why = first["cache"][0]["why"].as_str().unwrap_or_default();
    assert!(
        why.contains("Reuse stays off for it from now on"),
        "{first}"
    );
    let (second, out) = s.json_env(&["run", "data", "--cache"], &env);
    assert_eq!(code(&out), 0, "{second}");
    assert_eq!(second["cache"][0]["decision"], "unkeyable", "{second}");
    fs::write(root.join("data.txt"), "bad\n").unwrap();
    let (third, out) = s.json_env(&["run", "data", "--cache"], &env);
    assert_eq!(code(&out), 1, "a reused pass hid the change: {third}");
    assert_ne!(third["cache"][0]["decision"], "hit", "{third}");
}

#[test]
fn no_cache_leaves_the_project_cache_untouched() {
    let s = Sample::new();
    let id = "untouched";
    fs::write(
        s.dir.path().join("fastgate.toml"),
        format!(
            "[project]\nid = \"{id}\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n"
        ),
    )
    .unwrap();
    let home = Home::open(&Located {
        path: s.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    // Retention that keeps nothing, so a prune on exit would remove the stored pass below.
    fs::write(
        home.root().join("fastgate.toml"),
        format!("{DISK_RESERVE}[cache]\nmax-pass-bytes = 0\nmax-trace-bytes = 0\n"),
    )
    .unwrap();
    let project = ProjectId::explicit(id).unwrap();
    let results = home.cache_dir(CacheShare::Results, &project).unwrap().0;
    let ordinary = results.join("ordinary-v2");
    fs::create_dir_all(&ordinary).unwrap();
    let pass = ordinary.join(format!("pass-{}.json", "a".repeat(64)));
    fs::write(&pass, b"stored").unwrap();
    let project_cache = results.parent().unwrap().to_owned();
    let before = listing(&project_cache);

    let out = s.run_env(&["run", "t", "--no-cache", "--json"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(pass.exists(), "the automatic prune ran");
    assert_eq!(listing(&project_cache), before);
}

/// Every path under `root` with its length and modification time.
fn listing(root: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                pending.push(entry.path());
            }
            found.insert(entry.path(), (meta.len(), meta.modified().unwrap()));
        }
    }
    found
}
