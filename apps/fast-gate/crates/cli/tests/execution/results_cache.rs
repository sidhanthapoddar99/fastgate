use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn delta_runs_targets_without_observed_evidence_and_keeps_the_explanation() {
    let s = Sample::new();
    let (changed, first) = s.json(&["run", "--changed", "HEAD~1"]);
    let (delta, next) = s.json(&["run", "--delta", "HEAD~1"]);
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    assert_eq!(code(&next), 0, "{}", stdout(&next));
    assert_eq!(changed["base"], delta["base"]);
    assert_eq!(delta["targets"][0]["status"], "passed");
    assert_eq!(
        delta["cache"],
        json!([{
            "target": "t",
            "decision": "unkeyable",
            "why": "the target has no verified protected execution view"
        }])
    );
    let dir = Path::new(delta["run_dir"].as_str().expect("run dir"));
    let bytes = std::fs::read(dir.join("cache.json")).expect("retained explanation");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        delta["cache"]
    );
}

#[test]
fn rerun_and_filtered_runs_bypass_reuse() {
    let s = Sample::new();
    for extra in [vec!["--rerun"], vec!["--no-cache"], vec!["--case", "t"]] {
        let (doc, out) = s.json(&[vec!["run", "t"], extra].concat());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "bypassed");
        assert_eq!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn landing_explicitly_bypasses_result_reuse() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--json"], &[("CTL_MERGE", "1")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(
        doc["cache"][0],
        json!({
            "target": "t",
            "decision": "bypassed",
            "why": "landing checks use the full selection"
        })
    );
}

#[test]
fn why_shows_the_reason_even_with_only_summary_output() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--quiet", "--why"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("cache t — the target has no verified protected execution view"));
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_pass_and_runs_again_after_a_one_byte_edit() {
    verify_live_reuse("");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_a_pass_that_observed_cpu_affinity() {
    verify_live_reuse(", \"affinity\"");
}

fn verify_live_reuse(extra_arg: &str) {
    let fixture = LiveCommand::new(extra_arg, "15s");
    fixture.wait_for_source();
    let mut measured = std::time::Instant::now();
    let (status, first) = fixture.run();
    let cold = measured.elapsed();
    assert_eq!(
        (status, &first["cache"][0]["decision"]),
        (0, &json!("miss")),
        "{first}"
    );
    measured = std::time::Instant::now();
    let (status, second) = fixture.run();
    let warm = measured.elapsed();
    assert_eq!(
        (status, &second["cache"][0]["decision"]),
        (0, &json!("hit")),
        "{second}"
    );
    assert_eq!(second["width"], 0);
    std::fs::write(fixture.work.path().join("input"), b"!").unwrap();
    measured = std::time::Instant::now();
    let (status, third) = fixture.run();
    let edited = measured.elapsed();
    assert_eq!(
        (status, &third["targets"][0]["status"]),
        (1, &json!("failed")),
        "{third}"
    );
    assert_eq!(third["width"], 1);
    println!("whole command cold={cold:?}, hit={warm:?}, edited={edited:?}");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_result_after_the_sealed_runtime_cap() {
    let fixture = LiveCommand::new(", \"hang\"", "5s");
    let (status, doc) = fixture.run();
    assert_eq!(status, 3, "{doc}");
    assert!(
        doc.to_string().contains("reached its caller's deadline"),
        "{doc}"
    );
    assert_ne!(doc["cache"][0]["decision"], "hit");
}

struct LiveCommand {
    work: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl LiveCommand {
    fn new(extra_arg: &str, timeout: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let work = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = work.path();
        let program = root.join("command");
        let source =
            std::env::var_os("FAST_GATE_TEST_CACHE_COMMAND").expect("static command fixture");
        std::fs::copy(source, &program).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("input"), b"A").unwrap();
        std::fs::write(
            root.join("fast-gate.toml"),
            format!(
                r#"
[project]
deterministic-apart-from-traced-inputs = true
result-cache-clock-ttl = "5m"

[target.t]
runner = "command"
command = ["./command", "input"{extra_arg}]
timeout = "{timeout}"

[target.t.env]
LC_ALL = "C"
TZ = "UTC0"

[target.t.audit]
environment = []
"#
            ),
        )
        .unwrap();
        crate::common::git(root, &["init", "-q", "-b", "main"]);
        crate::common::git(root, &["add", "--", "command", "input", "fast-gate.toml"]);
        crate::common::git(root, &["commit", "-q", "-m", "tracked inputs"]);
        Self { work, home }
    }

    fn wait_for_source(&self) {
        use std::os::unix::fs::MetadataExt;
        let changed = ["command", "input", "fast-gate.toml"]
            .map(|path| {
                let stat = std::fs::metadata(self.work.path().join(path)).unwrap();
                std::time::UNIX_EPOCH
                    + std::time::Duration::new(stat.ctime() as u64, stat.ctime_nsec() as u32)
            })
            .into_iter()
            .max()
            .unwrap();
        wait_until_cacheable(changed);
    }

    fn run(&self) -> (i32, Value) {
        let out = crate::common::fixture::run(
            self.work.path(),
            self.home.path(),
            &["run", "t", "--json"],
            &[("FASTGATE_GUARD", "required")],
        );
        let doc = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|why| panic!("{why}: {}", stdout(&out)));
        (code(&out), doc)
    }
}

fn wait_until_cacheable(changed: std::time::SystemTime) {
    use std::time::{Duration, SystemTime};
    let cacheable = changed + Duration::from_secs(2);
    let left = || {
        cacheable
            .duration_since(SystemTime::now())
            .unwrap_or_default()
    };
    while !left().is_zero() {
        std::thread::park_timeout(left());
    }
}
