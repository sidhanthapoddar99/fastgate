use super::{RECORD, project, toolchain, tools};
use crate::common::{self, Sample, fixture};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Output;

const PARSER_MODE: &str = "FG_TEST_RUST_TRACE_PARSER_MEMORY";

#[test]
fn parser_memory_is_isolated_from_the_plain_case_at_both_caps() {
    if common::guard_off() {
        return;
    }
    let sample = project(SOURCE);
    let (path, home, rustup) = toolchain(&sample);
    let settings = tools(&path, &home, &rustup);
    let baseline = run(&sample, &settings, None);
    let fitting = run(&sample, &settings, Some("case-fit"));
    let capped = run(&sample, &settings, Some("case-over-cap"));

    assert_eq!(baseline["cases"]["passed"], 1);
    for recorded in [&fitting, &capped] {
        assert_eq!(recorded["cases"], baseline["cases"]);
        for field in ["state", "reason", "targets", "first_failure"] {
            assert_eq!(recorded["verdict"][field], baseline["verdict"][field]);
        }
        assert!(
            recorded["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|diagnostic| diagnostic["code"] != "FG8024"),
            "{recorded}"
        );
    }
    let completed = fs::read_to_string(log_path(&fitting)).unwrap();
    assert!(
        !completed.contains("Rust recorder memory limit reached"),
        "{completed}"
    );
    assert_recorder_oom(log_path(&capped));
}

fn assert_recorder_oom(log: &Path) {
    let text = fs::read_to_string(log).unwrap();
    let limit = text
        .lines()
        .find(|line| line.contains("Rust recorder memory limit reached"))
        .unwrap_or_else(|| panic!("{text}"));
    for counter in ["max", "oom_kill"] {
        let count = limit
            .split_once(&format!("{counter} "))
            .and_then(|(_, rest)| rest.split([',', ')', ' ']).next())
            .and_then(|value| value.parse::<u64>().ok());
        assert!(count.is_some_and(|count| count > 0), "{limit}");
    }
    assert!(!log.with_extension("cases.json").exists());
}

fn log_path(document: &Value) -> &Path {
    Path::new(document["targets"][0]["log"].as_str().unwrap())
}

fn run(sample: &Sample, settings: &[(&str, &str)], mode: Option<&str>) -> Value {
    let (mut command, runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    command.env_remove(PARSER_MODE);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"LD_") {
            command.env_remove(name);
        }
    }
    let marker = common::scratch_runtime(runtime.path()).join("trace-parser-memory");
    if let Some(mode) = mode {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&marker)
            .unwrap();
        command.env(PARSER_MODE, mode).envs(RECORD.iter().copied());
    }
    let output = command
        .args(["run", "--no-cache", "rust", "--json"])
        .env_remove("CARGO_INCREMENTAL")
        .env("FG_TEST_COLD_MEMORY_MIB", "512")
        .envs(
            settings
                .iter()
                .copied()
                .filter(|(name, _)| !name.starts_with("LD_")),
        )
        .output()
        .unwrap();
    let document = checked_document(&output);
    if let Some(mode) = mode {
        let lines = fs::read_to_string(marker).unwrap();
        assert_marker(mode, &lines, &document);
    }
    document
}

fn checked_document(output: &Output) -> Value {
    let document: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|why| {
        panic!(
            "invalid run report: {why}\n{}\n{}",
            common::stdout(output),
            common::stderr(output)
        )
    });
    assert_eq!(
        common::code(output),
        0,
        "{}\n{}\n{}",
        common::stdout(output),
        common::stderr(output),
        log(&document)
    );
    document
}

fn log(document: &Value) -> String {
    document["targets"][0]["log"]
        .as_str()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default()
}

fn assert_marker(mode: &str, marker: &str, document: &Value) {
    let mut lines = marker.lines();
    let words: Vec<_> = lines
        .next()
        .unwrap_or_default()
        .split_ascii_whitespace()
        .collect();
    assert!(
        words.len() == 3 && words[0] == mode && words[1].ends_with("/rust-recorder"),
        "expected one decoder in the recorder cgroup, got {marker:?}\n{}",
        log(document)
    );
    if mode == "case-fit" {
        let overlap = lines.next().unwrap_or_default();
        assert!(
            overlap.starts_with("case-overlap "),
            "{marker:?}\n{}",
            log(document)
        );
        eprintln!("{overlap}");
    }
    assert!(lines.next().is_none(), "unexpected marker rows: {marker:?}");
}

const SOURCE: &str = r#"
use std::{fs, io::{self, Write}, path::{Path, PathBuf}, time::{Duration, Instant}};

const MIB: usize = 1 << 20;

fn groups() -> (PathBuf, PathBuf) {
    let membership = fs::read_to_string("/proc/self/cgroup").unwrap();
    let relative = membership.trim().strip_prefix("0::/").unwrap();
    let group = PathBuf::from("/sys/fs/cgroup").join(relative);
    let verdict = group.parent().unwrap();
    assert_eq!(verdict.file_name().unwrap(), "verdict");
    (verdict.to_owned(), verdict.with_file_name("rust-recorder"))
}

fn marker() -> PathBuf {
    PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").unwrap()).join("trace-parser-memory")
}

fn current(group: &Path) -> usize {
    fs::read_to_string(group.join("memory.current")).unwrap().trim().parse().unwrap()
}

fn limit(group: &Path, file: &str) -> Option<usize> {
    let text = match fs::read_to_string(group.join(file)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => panic!("{error}"),
    };
    (text.trim() != "max").then(|| text.trim().parse().unwrap())
}

fn ancestor_room(verdict: &Path) -> usize {
    verdict.ancestors().skip(1)
        .take_while(|group| group.starts_with("/sys/fs/cgroup"))
        .filter_map(|group| {
            let ceiling = ["memory.max", "memory.high"].into_iter()
                .filter_map(|name| limit(group, name)).min()?;
            Some(ceiling.saturating_sub(current(group)))
        })
        .min().unwrap()
}

struct Fit {
    verdict: PathBuf,
    recorder: PathBuf,
    bytes: usize,
}

fn fit() -> Fit {
    let (verdict, recorder) = groups();
    let ready = marker();
    wait_for(|| fs::metadata(&ready).unwrap().len() > 0);
    let slack = 24 * MIB;
    let before = current(&verdict);
    let existing_limit = limit(&verdict, "memory.max").unwrap_or(usize::MAX);
    let bytes = (160 * MIB)
        .min(ancestor_room(&verdict).saturating_sub(2 * slack))
        .min(existing_limit.saturating_sub(before).saturating_sub(slack));
    assert!(bytes >= 96 * MIB, "{bytes} bytes of safe ancestor headroom");
    let cap = before.checked_add(bytes + slack).unwrap();
    assert!(current(&verdict) <= cap && cap <= existing_limit);
    fs::write(verdict.join("memory.max"), cap.to_string()).unwrap();
    assert_eq!(limit(&verdict, "memory.max"), Some(cap));
    Fit { verdict, recorder, bytes }
}

fn near_cap(group: &Path) -> (usize, usize) {
    let used = current(group);
    let cap = limit(group, "memory.max").unwrap();
    assert!(
        used < cap && cap - used <= 64 * MIB && used >= cap - cap / 5,
        "{} used {used} of {cap} bytes",
        group.display()
    );
    let events = fs::read_to_string(group.join("memory.events.local")).unwrap();
    for counter in ["max 0", "oom 0", "oom_kill 0"] {
        assert!(events.lines().any(|line| line == counter), "{events}");
    }
    (used, cap)
}

fn verify_overlap(fit: &Fit) {
    let (verdict, verdict_cap) = near_cap(&fit.verdict);
    let (recorder, recorder_cap) = near_cap(&fit.recorder);
    assert!(verdict + recorder > verdict_cap);
    assert!(ancestor_room(&fit.verdict) > 0);
    let mut output = fs::OpenOptions::new().append(true).open(marker()).unwrap();
    writeln!(output, "case-overlap verdict={verdict}/{verdict_cap} recorder={recorder}/{recorder_cap}")
        .unwrap();
}

fn recorder_was_killed() -> bool {
    let (_, recorder) = groups();
    fs::read_to_string(recorder.join("memory.events.local")).unwrap().lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .is_some_and(|count| count.parse::<u64>().unwrap() > 0)
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < until, "the recorder did not reach the requested state");
        std::thread::yield_now();
    }
}

#[test]
fn passes_with_resident_memory() {
    let mode = std::env::var("FG_TEST_RUST_TRACE_PARSER_MEMORY");
    let fit = (mode.as_deref() == Ok("case-fit")).then(fit);
    let over_cap = mode.as_deref() == Ok("case-over-cap");
    // Leave room under the enclosing 512 MiB cap when forcing the recorder's own OOM.
    let ordinary = if over_cap { 48 * MIB } else { 160 * MIB };
    let memory = vec![0x5au8; fit.as_ref().map_or(ordinary, |fit| fit.bytes)];
    if over_cap {
        wait_for(recorder_was_killed);
    }
    if let Some(fit) = &fit {
        verify_overlap(fit);
    }
    std::hint::black_box(&memory);
}
"#;
