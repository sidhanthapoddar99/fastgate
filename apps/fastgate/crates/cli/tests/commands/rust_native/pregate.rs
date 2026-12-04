//! A speculative Clippy producer must earn the same pass the foreground gate would validate.

mod cut4;

use super::{LIB, configure_project, git};
use crate::common::{LIGHT_JOBS, Sample, code, fx_shadow, guard_off, warm::until_hit};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const GATE: &[&str] = &["gate", "--changed"];
const SOURCE: &str = "src/lib.rs";

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.0.id() as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let _ = self.0.wait();
    }
}

struct Fixture {
    sample: Sample,
    path: String,
    rustup: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sample = configure_project(Sample::in_target_dir());
        let root = sample.dir.path();
        let config = root.join("fastgate.toml");
        let text = fs::read_to_string(&config).unwrap();
        let (keep, _) = text.split_once("[target.format]").unwrap();
        fs::write(&config, keep).unwrap();
        git(root, &["commit", "-qam", "configure the pre-gate fixture"]);
        fx_shadow::enable_reuse(&sample);
        fx_shadow::prepare_compiler_outputs(&sample);
        let global = sample.home.path().join("fastgate/fastgate.toml");
        let text = fs::read_to_string(&global).unwrap();
        fs::write(
            global,
            format!("{text}\n[pregate]\nenabled = true\ncheckouts = [{root:?}]\n"),
        )
        .unwrap();
        let path = fx_shadow::path(&sample);
        let rustup = fx_shadow::rustup_home(&sample);
        Self {
            sample,
            path,
            rustup,
        }
    }

    fn env(&self) -> [(&str, &str); 6] {
        [
            LIGHT_JOBS,
            ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
            ("PATH", &self.path),
            ("RUSTUP_HOME", self.rustup.to_str().unwrap()),
            ("LC_CTYPE", "C.UTF-8"),
            ("FG_FIXTURE_EXCLUSIVE_ARTIFACTS", "1"),
        ]
    }

    fn edit(&self, value: &str) {
        fs::write(
            self.sample.dir.path().join(SOURCE),
            format!("{LIB}// {value}\n"),
        )
        .unwrap();
    }

    fn foreground(&self) -> Value {
        let (doc, out) = self.sample.json_with_closed_inheritance(GATE, &self.env());
        assert_eq!(code(&out), 0, "{doc:#}");
        doc
    }

    fn serve(&self) -> Service {
        let child = self
            .sample
            .command()
            .args(["pregate", "serve"])
            .envs(self.env())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut service = Service(child);
        wait_ready(&mut service);
        service
    }
}

fn clippy(doc: &Value) -> &Value {
    doc["rungs"][0]["details"]["cache"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|note| note["target"] == "clippy")
        .unwrap_or_else(|| panic!("missing Clippy cache note: {doc:#}"))
}

fn wait_ready(service: &mut Service) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let fd = format!("/proc/{}/fdinfo", service.0.id());
    while Instant::now() < deadline {
        if let Some(status) = service.0.try_wait().unwrap() {
            use std::io::Read;
            let mut details = String::new();
            service
                .0
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut details)
                .unwrap();
            service
                .0
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut details)
                .unwrap();
            panic!("idle service exited with {status} before watching: {details}");
        }
        let watched = fs::read_dir(&fd)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                fs::read_to_string(entry.path()).is_ok_and(|text| text.contains("inotify wd:"))
            });
        if watched {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("idle service never installed an inotify watch");
}

fn segments(root: &Path) -> usize {
    if root.file_name().is_some_and(|name| name == "seg") {
        return fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "seg"))
            .count();
    }
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| segments(&entry.path()))
        .sum()
}

#[test]
fn foreground_credits_speculative_clippy_without_starting_its_tool() {
    if cannot_host_service() {
        return;
    }
    let f = Fixture::new();
    f.edit("baseline for enrollment");
    until_hit(
        &f.sample,
        &[],
        || f.foreground(),
        |doc| clippy(doc)["decision"] == "hit",
    );
    let before_timings = native_timing_sequence(&f.sample);
    let service = f.serve();
    let cache = f.sample.home.path().join("fastgate/cache");
    let before = segments(&cache);
    f.edit("speculative edit");
    wait_for_segment(&cache, before);
    drop(service);
    assert_eq!(native_timing_sequence(&f.sample), before_timings);
    let (doc, trace) = traced_gate(&f);
    assert_eq!(clippy(&doc)["decision"], "hit", "{doc:#}");
    assert!(
        clippy(&doc)["why"].as_str().unwrap().contains("pregate-"),
        "{doc:#}"
    );
    assert!(!trace.contains("/bin/cargo\""), "{trace}");
}

fn native_timing_sequence(sample: &Sample) -> i64 {
    let home = sample.home.path().join("fastgate");
    fastgate_timings::open_reader_at(&home)
        .unwrap()
        .unwrap()
        .connection()
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM native_timing",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn wait_for_segment(cache: &Path, before: usize) {
    let deadline = Instant::now() + Duration::from_secs(14);
    while segments(cache) <= before {
        assert!(
            Instant::now() < deadline,
            "idle worker never published a segment"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn traced_gate(fixture: &Fixture) -> (Value, String) {
    let command = fixture.sample.command();
    let trace = fixture.sample.views.path().join("foreground.exec");
    let out = Command::new("/usr/bin/python3")
        .current_dir(fixture.sample.dir.path())
        .env_clear()
        .envs(
            command
                .get_envs()
                .filter_map(|(key, value)| Some((key, value?))),
        )
        .envs(fixture.env())
        .args([
            "-c",
            "import subprocess, sys; sys.exit(subprocess.call(sys.argv[1:], close_fds=True))",
        ])
        .args(["/usr/bin/strace", "-f", "-e", "execve", "-o"])
        .arg(&trace)
        .arg(command.get_program())
        .args(GATE)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stdout));
    (
        serde_json::from_slice(&out.stdout).unwrap(),
        fs::read_to_string(trace).unwrap(),
    )
}

const SLOW_BUILD: &str = r#"
    exec 9>"$CARGO_TARGET_DIR/.cargo-build-lock"
    /usr/bin/flock -n 9 || exit 93
    if [ ! -e .fastgate-settings/blocked-clippy ]; then
      printf '%s\n' "$$" > .fastgate-settings/blocked-clippy
      /usr/bin/sleep 30
    fi
"#;

impl Fixture {
    fn add_slow_build(&self) {
        let cargo = self
            .rustup
            .join("toolchains/1.100.1-test-fixture/bin/cargo");
        let original = fs::read_to_string(&cargo).unwrap();
        let anchor = r#"    test -n "$CARGO_TARGET_DIR""#;
        assert!(original.contains(anchor));
        fs::write(
            cargo,
            original.replace(anchor, &format!("{anchor}\n{SLOW_BUILD}")),
        )
        .unwrap();
    }

    fn blocked_build(&self) -> std::path::PathBuf {
        let marker = self
            .sample
            .dir
            .path()
            .join(".fastgate-settings/blocked-clippy");
        let started = wait_for(&marker);
        format!("/proc/{started}").into()
    }
}

fn wait_for(path: &Path) -> u32 {
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(value) = fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            return value;
        }
        assert!(Instant::now() < until, "{} was not written", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_foreground_gate_frees_the_speculative_clippy_build_lock() {
    if cannot_host_service() {
        return;
    }
    let f = Fixture::new();
    f.add_slow_build();
    let _service = f.serve();
    f.edit("start a speculative build");
    let build = f.blocked_build();
    assert!(build.exists());
    let started = Instant::now();
    let foreground = f
        .sample
        .command()
        .args(GATE)
        .arg("--json")
        .envs(f.env())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while build.exists() && started.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let latency = started.elapsed();
    eprintln!("foreground retired the speculative Clippy build in {latency:?}");
    let output = foreground.wait_with_output().unwrap();
    assert_eq!(
        code(&output),
        0,
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        latency < Duration::from_millis(100),
        "Clippy retired after {latency:?}"
    );
}

#[test]
fn another_edit_stops_the_active_clippy_without_a_published_pass() {
    if cannot_host_service() {
        return;
    }
    let f = Fixture::new();
    f.add_slow_build();
    let _service = f.serve();
    let cache = f.sample.home.path().join("fastgate/cache");
    let before = segments(&cache);
    f.edit("start a speculative build");
    let build = f.blocked_build();
    assert!(build.exists());
    f.edit("replace the edit while it is checking");
    let until = Instant::now() + Duration::from_secs(2);
    while build.exists() {
        assert!(
            Instant::now() < until,
            "the old speculative build is still running"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        segments(&cache),
        before,
        "the cancelled edit published a segment"
    );
}

fn cannot_host_service() -> bool {
    guard_off()
        || std::thread::available_parallelism().is_ok_and(|width| width.get() < 8)
        || fastgate_queue::machine::cgroup::bounds().is_ok_and(|bounds| {
            bounds.iter().any(|bound| {
                fastgate_queue::machine::cgroup::memory(bound)
                    .is_ok_and(|cap| cap.is_some_and(|cap| cap.max < 16 << 30))
            })
        })
}
