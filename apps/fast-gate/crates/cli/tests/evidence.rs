//! A target passes only on whole evidence, end to end: a stand-in `cargo` in front of the real one
//! breaks one producer at a time, and the run must never read the break as a pass, nor let a
//! later step's error stand in place of an earlier fault.

mod common;

use common::fixture;
use common::{code, stdout};
use serde_json::Value;
use std::path::Path;

fn json(out: &std::process::Output) -> Value {
    serde_json::from_str(&stdout(out)).unwrap_or_else(|e| panic!("{e}: {}", stdout(out)))
}

/// A `PATH` whose `cargo` runs `body` first, with the real cargo as `$real` and Cargo's own
/// arguments as `"$@"`, then hands over to the real cargo.
fn stand_in(folder: &Path, body: &str) -> String {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join("cargo"))
        .find(|p| p.is_file())
        .expect("a cargo on PATH");
    let bin = folder.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = format!(
        "#!/bin/sh\nreal='{}'\n{body}\nexec \"$real\" \"$@\"\n",
        real.display()
    );
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, script).expect("write");
    std::fs::set_permissions(&cargo, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}:{path}", bin.display())
}

/// A config beside the fixture's own, under its ignored build folder, so the checkout stays clean.
fn config(dir: &Path, name: &str, text: &str) -> String {
    std::fs::create_dir_all(dir.join("target")).expect("mkdir");
    let path = dir.join("target").join(name);
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

#[test]
fn a_miss_beside_a_crashed_run_is_never_excused_by_a_passing_peer() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    // `cargo nextest run` dies before any suite starts; the list that follows is whole and the
    // filter matches none of it.
    let path = stand_in(
        tools.path(),
        "[ \"$1 $2\" = 'nextest run' ] && { echo 'it broke' >&2; exit 2; }",
    );
    let cfg = config(
        &dir,
        "crash-peer.toml",
        "[target.all]\nrunner = \"nextest\"\nmanifest = \"../Cargo.toml\"\n\n\
         [target.peer]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    );
    let out = fixture::run(
        &dir,
        home.path(),
        &[
            "run", "all", "peer", "--config", &cfg, "--filter", "peer", "--json",
        ],
        &[("PATH", &path)],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(doc["targets"][1]["status"], "passed", "{doc}");
    assert!(
        doc.to_string().contains("FG6022"),
        "the crash is named: {doc}"
    );
}

#[test]
fn a_list_that_fails_to_build_never_hides_the_crash_or_the_kill_before_it() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let cfg = config(
        &dir,
        "short.toml",
        "[target.all]\nrunner = \"nextest\"\nmanifest = \"../Cargo.toml\"\ntimeout = \"3s\"\n",
    );
    for (what, run) in [
        ("a crash", "exit 2"),
        ("a kill at the target's cap", "sleep 60"),
    ] {
        let tools = tempfile::tempdir().expect("temp");
        let path = stand_in(
            tools.path(),
            &format!(
                "[ \"$1 $2\" = 'nextest run' ] && {{ {run}; }}\n[ \"$1 $2\" = 'nextest list' ] && exit 101"
            ),
        );
        let out = fixture::run(
            &dir,
            home.path(),
            &["run", "all", "--config", &cfg, "--json"],
            &[("PATH", &path)],
        );
        let doc = json(&out);
        assert_eq!(code(&out), 3, "{what} stands beside the failed list: {doc}");
        assert!(
            doc.to_string().contains("FG6012"),
            "the list's build failure is kept too: {doc}"
        );
    }
}

#[test]
fn cases_whose_ids_meet_once_masked_are_judged_apart() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    // nextest runs every case, then the report loses `with space`, its counts made to agree. Two
    // secrets mask `call(1)` and `with space` to one shown ID, and `call(1)`'s row must not stand
    // for both.
    let path = stand_in(
        tools.path(),
        "if [ \"$1 $2\" = 'nextest run' ]; then\n  \"$real\" \"$@\"; status=$?\n  \
         for a in \"$@\"; do case \"$a\" in fast-gate:*) cfg=${a#fast-gate:};; esac; done\n  \
         junit=$(dirname \"$cfg\")/junit.xml\n  \
         sed -i -e '/name=\"with space\"/d' -e 's/ tests=\"11\"/ tests=\"10\"/' \
         -e 's/name=\"foo::odd\" tests=\"5\"/name=\"foo::odd\" tests=\"4\"/' \"$junit\"\n  \
         exit $status\nfi",
    );
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[
            ("PATH", &path),
            ("FIXTURE_TOKEN", "call(1)"),
            ("FIXTURE_TOKEN_TWO", "with space"),
        ],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
    let shown = doc.to_string();
    assert!(
        !shown.contains("call(1)") && !shown.contains("with space"),
        "{doc}"
    );
}

#[test]
fn a_case_that_started_and_never_ended_is_never_excused_by_the_list_or_its_peers() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    // The stream announces a case that never ends and that neither the list nor the report
    // names, beside cases that all pass.
    let path = stand_in(
        tools.path(),
        "if [ \"$1 $2\" = 'nextest run' ]; then\n  out=$(mktemp)\n  \"$real\" \"$@\" > \"$out\"; status=$?\n  \
         echo '{\"type\":\"test\",\"event\":\"started\",\"name\":\"foo::foo$tests::ghost\"}'\n  \
         cat \"$out\"; rm -f \"$out\"\n  exit $status\nfi",
    );
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[("PATH", &path)],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("started and never ended"), "{doc}");
}

/// Every file under `dir` that holds `secret`.
fn holding(dir: &Path, secret: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_owned()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).expect("list").flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(secret))
            {
                found.push(p.display().to_string());
            }
        }
    }
    found
}

#[test]
fn a_list_that_fails_is_still_kept_masked() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    // The run dies, so the list must stand in for it; the list writes every case, then fails.
    let path = stand_in(
        tools.path(),
        "[ \"$1 $2\" = 'nextest run' ] && exit 2\n\
         [ \"$1 $2\" = 'nextest list' ] && { \"$real\" \"$@\"; exit 2; }",
    );
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[("PATH", &path), ("FIXTURE_TOKEN", "with space")],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 3, "{doc}");
    let run_dir = doc["run_dir"].as_str().expect("a run folder");
    assert_eq!(
        holding(Path::new(run_dir), "with space"),
        Vec::<String>::new(),
        "{doc}"
    );
}

#[test]
fn a_filter_that_matches_nothing_is_never_shown_raw() {
    let home = tempfile::tempdir().expect("temp");
    let fixture_dir = fixture::workspace();
    let cfg = config(
        &fixture_dir,
        "miss.toml",
        "[target.c]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
         [target.all]\nrunner = \"nextest\"\nmanifest = \"../Cargo.toml\"\n",
    );
    for target in ["c", "all"] {
        let out = fixture::run(
            &fixture_dir,
            home.path(),
            &[
                "run",
                target,
                "--config",
                &cfg,
                "--filter",
                "hush-hush-value",
            ],
            &[("DEPLOY_TOKEN", "hush-hush-value")],
        );
        let all = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
        assert!(!all.contains("hush-hush"), "target {target}: {all}");
        assert!(
            all.contains("[redacted]"),
            "target {target}: the miss is still told: {all}"
        );
    }
}

#[test]
fn details_only_the_final_report_gives_reach_the_log() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    // The stream ends the failing case under an ID it resolves; the report then gives output
    // the stream never did.
    let path = stand_in(
        tools.path(),
        "if [ \"$1 $2\" = 'nextest run' ]; then\n  \"$real\" \"$@\"; status=$?\n  \
         for a in \"$@\"; do case \"$a\" in fast-gate:*) cfg=${a#fast-gate:};; esac; done\n  \
         junit=$(dirname \"$cfg\")/junit.xml\n  \
         sed -i -e 's|<system-out>|<system-out>said-only-in-the-report |' -e 's|<system-err>|<system-err>said-only-in-the-report |' \"$junit\"\n  \
         exit $status\nfi",
    );
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[("PATH", &path), ("FIXTURE_FAIL", "v1.2")],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 1, "{doc}");
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("a log"))
        .expect("the log");
    assert!(log.contains("said-only-in-the-report"), "{log}");
}
