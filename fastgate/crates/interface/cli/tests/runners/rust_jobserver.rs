//! Compiler jobs and test cases draw from the run's threads as one count: a running Cargo build
//! grows when threads free up, and no case runs on a thread a compiler job holds. The fixtures
//! count the jobs that really ran, from build scripts that log their spans, not the job count a
//! build was started with.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{FIXED_QUEUE, Sample, fixture, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// The threads of the run's share.
const SHARE: usize = 8;

/// A build script that holds its job for `millis` and logs its span in the workspace's
/// `build-times`.
fn slow_build(millis: u64) -> String {
    format!(
        r#"fn main() {{
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let start = now();
    std::thread::sleep(std::time::Duration::from_millis({millis}));
    let line = format!("{{start}} {{}}\n", now());
    let times = concat!(env!("CARGO_MANIFEST_DIR"), "/../build-times");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(times).unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
}}
"#
    )
}

/// A test case that logs its span in the workspace's `case-times`, around a sleep of `millis`.
fn timed_case(name: &str, millis: u64) -> String {
    format!(
        r#"
#[test]
fn {name}() {{
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let start = now();
    std::thread::sleep(std::time::Duration::from_millis({millis}));
    let line = format!("{{start}} {{}} {{}}\n", now(), env!("CARGO_PKG_NAME"));
    let times = concat!(env!("CARGO_MANIFEST_DIR"), "/../case-times");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(times).unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
}}
"#
    )
}

/// The spans logged in `file` below `root`: start, end and the rest of the line.
fn spans(root: &Path, file: &str) -> Vec<(f64, f64, String)> {
    let text = fs::read_to_string(root.join(file)).unwrap_or_default();
    text.lines()
        .map(|line| {
            let mut words = line.splitn(3, ' ');
            let mut time = || words.next().and_then(|w| w.parse().ok()).expect("a time");
            (time(), time(), words.next().unwrap_or_default().to_owned())
        })
        .collect()
}

/// How many of `spans` ran at once at `at`.
fn at_once(spans: &[(f64, f64, String)], at: f64) -> usize {
    spans
        .iter()
        .filter(|(from, to, _)| *from <= at && at < *to)
        .count()
}

/// The most of `spans` that ran at once at any start of `moments` within `from..to`.
fn most(
    spans: &[(f64, f64, String)],
    moments: &[(f64, f64, String)],
    (from, to): (f64, f64),
) -> usize {
    moments
        .iter()
        .map(|(start, ..)| *start)
        .filter(|start| (from..to).contains(start))
        .map(|start| at_once(spans, start))
        .max()
        .unwrap_or(0)
}

/// A workspace of `crates`, plus `slow` crates `s1`... that each hold a build job for `millis`, on
/// which every crate in `depend` depends.
fn workspace(
    config: &str,
    crates: &[(&str, &str)],
    depend: &[&str],
    (slow, millis): (usize, u64),
) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "fastgate.toml", &crate::common::bounded(config));
    let names: Vec<String> = (1..=slow).map(|n| format!("s{n}")).collect();
    let deps: String = names
        .iter()
        .map(|name| format!("{name} = {{ path = '../{name}' }}\n"))
        .collect();
    let deps = format!("[dependencies]\n{deps}");
    let mut all: Vec<(&str, &str, &str)> =
        names.iter().map(|name| (name.as_str(), "", "")).collect();
    all.extend(crates.iter().map(|(name, source)| {
        let extra = if depend.contains(name) {
            deps.as_str()
        } else {
            ""
        };
        (*name, extra, *source)
    }));
    write_workspace(root, &all);
    for name in &names {
        write(root, &format!("{name}/build.rs"), &slow_build(millis));
    }
    generate_lockfile(root);
    sample
}

fn run(sample: &Sample, targets: &[&str]) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(targets.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let home = sample.home.path().join("fastgate");
    fixture::run_json(sample.dir.path(), &home, &args, &[FIXED_QUEUE])
}

/// When the file `name` below `root` was last written, in seconds since the epoch.
fn written(root: &Path, name: &str) -> f64 {
    let modified = fs::metadata(root.join(name)).and_then(|meta| meta.modified());
    let since = modified
        .expect("written")
        .duration_since(std::time::UNIX_EPOCH);
    since.expect("after the epoch").as_secs_f64()
}

/// `big` builds 24 crates whose build scripts each hold a job for a second, while `peer`, a
/// command capped at four threads, runs until six of those jobs ended. While `peer` runs, the build's jobs and
/// `peer`'s threads stay within the share. Once `peer` ends, nothing else can use its threads, so
/// the running build takes them and runs more jobs at once than it could before.
#[test]
fn a_running_build_grows_when_a_peer_ends_and_nothing_else_can_start() {
    let config = "[share]\ncpu = '8'\n\
        [target.big]\nrunner = 'rust'\npackages = ['big']\n\
        [target.peer]\nrunner = 'command'\nthreads = 4\n\
        command = ['sh', '-c', 'echo $FASTGATE_LEASE_THREADS > peer-width; i=0; \
        while [ \"$(cat build-times 2>/dev/null | wc -l)\" -lt 6 ] && [ $i -lt 600 ]; do \
        sleep 0.1; i=$((i + 1)); done; touch peer-done']\n";
    let sample = workspace(
        config,
        &[("big", "#[test] fn big() {}\n")],
        &["big"],
        (24, 1000),
    );
    let root = sample.dir.path();
    let (doc, exit) = run(&sample, &["big", "peer"]);
    assert_eq!(exit, 0, "{doc}");
    let jobs = spans(root, "build-times");
    let width: usize = fs::read_to_string(root.join("peer-width"))
        .expect("peer's width")
        .trim()
        .parse()
        .expect("a width");
    let ended = written(root, "peer-done");
    let first = jobs.iter().map(|(from, ..)| *from).fold(f64::MAX, f64::min);
    let shown = format!("peer on {width} ended at {ended}, jobs:\n{jobs:?}");
    assert!(first < ended, "the build started while peer ran: {shown}");
    let beside = most(&jobs, &jobs, (first, ended));
    assert!(
        beside + width <= SHARE,
        "{beside} jobs beside peer's {width} threads: {shown}"
    );
    let after = most(&jobs, &jobs, (ended, f64::MAX));
    assert!(
        after > beside,
        "the build ran {after} jobs at once after peer ended, {beside} before: {shown}"
    );
    assert!(
        after <= SHARE,
        "{after} jobs at once on {SHARE} threads: {shown}"
    );
}

/// `alpha` and `beta` build as one group in one output folder, and `alpha` waits for 16 crates
/// whose build scripts each hold a job for a second. `beta` needs none of them, so its cases run
/// early, while the group's build still runs. `gamma`, in a folder of its own, runs twelve cases
/// all the while. Compiler jobs and every running case together never pass the share, and
/// `beta`'s early cases still start before the build ends.
#[test]
fn compiler_jobs_and_cases_together_stay_within_the_share_and_early_cases_still_run() {
    let rust = |name: &str, more: &str| {
        format!("[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\n{more}\n")
    };
    let config = format!(
        "[share]\ncpu = '8'\n{}{}{}",
        rust("alpha", ""),
        rust("beta", ""),
        rust("gamma", "target-dir = 'target-gamma'"),
    );
    let many = |name: &str, count: usize| -> String {
        (0..count)
            .map(|n| format!("mod m{n} {{ {} }}\n", timed_case(name, 300)))
            .collect()
    };
    let (beta, gamma) = (many("beta", 4), many("gamma", 12));
    let crates = [
        ("alpha", "#[test] fn alpha() {}\n"),
        ("beta", beta.as_str()),
        ("gamma", gamma.as_str()),
    ];
    let sample = workspace(&config, &crates, &["alpha"], (16, 1000));
    let root = sample.dir.path();
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"]);
    assert_eq!(exit, 0, "{doc}");
    let jobs = spans(root, "build-times");
    let cases = spans(root, "case-times");
    let shown = format!("jobs:\n{jobs:?}\ncases:\n{cases:?}");
    let all: Vec<_> = jobs.iter().chain(&cases).cloned().collect();
    let peak = most(&all, &all, (0.0, f64::MAX));
    assert!(
        peak <= SHARE,
        "{peak} compiler jobs and cases at once on {SHARE} threads: {shown}"
    );
    let built = jobs.iter().map(|(_, to, _)| *to).fold(0.0, f64::max);
    let early = cases
        .iter()
        .filter(|(from, _, name)| name == "beta" && *from < built)
        .count();
    assert!(
        early > 0,
        "no case of beta started before the build ended: {shown}"
    );
}
