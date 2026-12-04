use super::{TARGET, run_output, run_with};
use crate::common::Sample;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

mod environment;
mod parser_pressure;
mod peak;
mod pressure;

const RECORD: &[(&str, &str)] = &[
    ("FG_RUST_CASE_RECORDING", "1"),
    ("FG_TEST_RUST_CASE_RECEIPT", "1"),
];

fn project(source: &str) -> Sample {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let fixtures = checkout.join("target");
    fs::create_dir_all(&fixtures).unwrap();
    super::project_at(Sample::on_disk_at(&fixtures), source)
}

fn toolchain(sample: &Sample) -> (String, String, String) {
    let cargo = Path::new(env!("CARGO")).canonicalize().unwrap();
    let bin = cargo.parent().unwrap();
    let rustup = cargo
        .ancestors()
        .nth(4)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let home = sample.home.path().join("cargo");
    fs::create_dir(&home).unwrap();
    let home = home.into_os_string().into_string().unwrap();
    // Initialize Cargo's own bookkeeping and leave an ordinary warm build in place.
    // The recorded run must still produce its executable in a new generation.
    let output = Command::new(cargo)
        .current_dir(sample.dir.path())
        .envs(tools(&path, &home, &rustup))
        .env_remove("CARGO_INCREMENTAL")
        .args(["test", "--no-run", "--offline", "--locked", "-j", "1"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        crate::common::stderr(&output)
    );
    (path, home, rustup)
}

fn tools<'a>(path: &'a str, home: &'a str, rustup: &'a str) -> [(&'static str, &'a str); 8] {
    // Cargo injects a library search path into integration test processes.
    [
        ("PATH", path),
        ("CARGO_HOME", home),
        ("RUSTUP_HOME", rustup),
        ("LD_PRELOAD", ""),
        ("LD_AUDIT", ""),
        ("LD_LIBRARY_PATH", ""),
        ("TERM", "dumb"),
        ("TERMINFO", "/usr/share/terminfo"),
    ]
}

#[test]
fn records_the_measured_streaming_producer_before_its_cargo_build() {
    if crate::common::guard_off() {
        return;
    }
    let sample = project("#[test] fn passes() {}\n");
    let (path, home, rustup) = toolchain(&sample);
    let (mut command, _runtime) =
        crate::common::fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"LD_") {
            command.env_remove(name);
        }
    }
    let output = command
        .args(["run", "--no-fail-fast", "rust", "--json"])
        .envs(
            tools(&path, &home, &rustup)
                .into_iter()
                .filter(|(name, _)| !name.starts_with("LD_")),
        )
        .envs(RECORD.iter().copied())
        .output()
        .unwrap();
    assert_eq!(
        crate::common::code(&output),
        0,
        "{}\n{}",
        crate::common::stdout(&output),
        crate::common::stderr(&output)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["cases"]["passed"], 1);
    let wire = receipt(&doc);
    let samples = wire["producer"]["recorded_launches"].as_array().unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].as_array().unwrap().len(), 32);
}

#[test]
fn a_large_recorded_build_preserves_the_runner_scratch_fence_and_ordinary_verdict() {
    if crate::common::guard_off() {
        return;
    }
    let sample = project("#[test] fn passes() { assert_eq!(2 + 2, 4); }\n");
    fs::write(
        sample.dir.path().join("build.rs"),
        r#"
        use std::{env, fs, io::Write, path::PathBuf};
        fn main() {
            let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("large-build-output");
            let mut file = fs::File::create(output).unwrap();
            let block = vec![0_u8; 1024 * 1024];
            for _ in 0..272 {
                file.write_all(&block).unwrap();
            }
        }
        "#,
    )
    .unwrap();

    let (path, home, rustup) = toolchain(&sample);
    let plain: Vec<_> = tools(&path, &home, &rustup)
        .into_iter()
        .chain([("FG_TEST_COLD_MEMORY_MIB", "3072")])
        .collect();
    let recorded: Vec<_> = plain
        .iter()
        .copied()
        .chain(RECORD.iter().copied())
        .collect();
    let baseline = run_with(&sample, 0, &plain);
    let observed = run_with(&sample, 0, &recorded);
    assert_eq!(baseline["cases"], observed["cases"]);
    assert_eq!(observed["cases"]["passed"], 1);
    let scratch = &observed["tmpfs"];
    assert_eq!(scratch["scratch_limit_bytes"], 256 << 20, "{observed}");
    assert!(
        scratch["scratch_peak_bytes"].as_u64().unwrap() <= 256 << 20,
        "{observed}"
    );
    let recorded = receipt(&observed);
    let path = Path::new(recorded["executables"][0]["path"].as_str().unwrap());
    assert!(path.starts_with(sample.dir.path().join("target/fastgate-producer")));
    assert!(
        !path.exists(),
        "the retired producer left an executable behind"
    );
}

#[test]
fn records_case_inputs_and_refuses_another_cases_output_and_an_oversized_log() {
    let sample = project(
        r#"
        use std::{fs, io::Write};
        #[test]
        fn a_reads_first() {
            assert_eq!(fs::read("first.txt").unwrap(), b"first");
        }
        #[test]
        fn b_reads_second() {
            assert_eq!(fs::read("second.txt").unwrap(), b"second");
        }
        #[test]
        fn c_writes_peer() {
            fs::File::create_new("generated.txt").unwrap().write_all(b"peer").unwrap();
        }
        #[test]
        fn d_reads_peer() {
            assert_eq!(fs::read("generated.txt").unwrap(), b"peer");
        }
        #[test]
        fn e_overflows() {
            for _ in 0..5500 {
                assert_eq!(fs::read("second.txt").unwrap(), b"second");
            }
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(dir.join("first.txt"), "first").unwrap();
    fs::write(dir.join("second.txt"), "second").unwrap();
    fs::write(dir.join("fastgate.toml"), format!("{TARGET}threads = 1\n")).unwrap();
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "case fixtures"]);

    let (path, home, rustup) = toolchain(&sample);
    let env: Vec<_> = tools(&path, &home, &rustup)
        .into_iter()
        .chain(RECORD.iter().copied())
        .collect();
    let doc = run_with(&sample, 0, &env);
    assert_eq!(doc["targets"][0]["cases"]["passed"], 5);
    let wire = receipt(&doc);
    let cases = wire["cases"].as_array().unwrap();
    let ids: Vec<_> = cases.iter().map(|case| &case["id"]).collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_case(&cases[0], "a_reads_first", "first.txt", "second.txt");
    assert_case(&cases[1], "b_reads_second", "second.txt", "first.txt");
    let executable = &cases[0]["executable"];
    assert_eq!(executable, &cases[1]["executable"]);
    assert!(
        wire["executables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|stamp| { &stamp["path"] == executable })
    );
    assert!(
        wire["producer"]["questions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| { q["act"] == "exec" && &q["path"] == executable })
    );
}

#[test]
fn a_case_keeps_its_verdict_when_its_optional_recorder_dies() {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    if status
        .lines()
        .find_map(|line| line.strip_prefix("TracerPid:"))
        .is_some_and(|pid| pid.trim() != "0")
    {
        // Linux does not allow the nested recorder to attach to an already traced payload.
        return;
    }
    let sample = project(
        r#"
        use std::{fs, process::Command, time::{Duration, Instant}};

        fn tracer_pid() -> u32 {
            fs::read_to_string("/proc/self/status").unwrap().lines()
                .find_map(|line| line.strip_prefix("TracerPid:")).unwrap()
                .trim().parse().unwrap()
        }

        fn owns_recorder(pid: u32) -> bool {
            let program = std::env::current_exe().unwrap();
            let argv = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
            let words: Vec<_> = argv.split(|byte| *byte == 0).collect();
            words.windows(3).any(|words| {
                words[0] == b"__fastgate-case-exec" && words[1] == b"recorded"
                    && words[2] == program.as_os_str().as_encoded_bytes()
            })
        }

        #[test]
        fn the_payload_survives() {
            let pid = tracer_pid();
            if pid != 0 && owns_recorder(pid) {
                assert!(Command::new("/bin/sh")
                    .args(["-c", "kill -KILL \"$1\"", "case-recorder"])
                    .arg(pid.to_string()).status().unwrap().success());
                let until = Instant::now() + Duration::from_secs(2);
                while tracer_pid() != 0 {
                    assert!(Instant::now() < until, "the case recorder stayed attached");
                    std::thread::yield_now();
                }
                fs::write("case-recorder-exited", b"payload continued").unwrap();
            }
            assert!(fs::File::open("Cargo.toml").is_ok());
        }
        "#,
    );
    let (path, home, rustup) = toolchain(&sample);
    let plain = tools(&path, &home, &rustup);
    let observed: Vec<_> = plain.into_iter().chain(RECORD.iter().copied()).collect();
    let marker = sample.dir.path().join("case-recorder-exited");
    let baseline = run_with(&sample, 0, &plain);
    assert!(!marker.exists());
    let recorded = run_with(&sample, 0, &observed);
    assert_eq!(recorded["cases"], baseline["cases"]);
    assert_eq!(recorded["cases"]["passed"], 1);
    let log = Path::new(recorded["targets"][0]["log"].as_str().unwrap());
    let continued = fs::read(marker).unwrap_or_else(|why| {
        panic!(
            "no proof of tracer detachment: {why}\n{}",
            fs::read_to_string(log).unwrap()
        )
    });
    assert_eq!(continued, b"payload continued");
    if log.with_extension("cases.json").exists() {
        assert!(receipt(&recorded)["cases"].as_array().unwrap().is_empty());
    }
}

#[test]
fn recording_preserves_case_timeout_and_leak_attribution() {
    let sample = project(
        r#"
        #[test]
        fn a_times_out() {
            loop { std::thread::park(); }
        }
        #[test]
        fn b_leaks_a_child() {
            std::process::Command::new("/bin/sleep").arg("600").spawn().unwrap();
        }
        #[test]
        fn c_passes() {
            assert_eq!(std::fs::read("fixture.txt").unwrap(), b"fixture");
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(dir.join("fixture.txt"), "fixture").unwrap();
    fs::write(
        dir.join("fastgate.toml"),
        format!("{}threads = 1\n", TARGET.replace("30s", "500ms")),
    )
    .unwrap();
    fs::create_dir(dir.join(".config")).unwrap();
    fs::write(
        dir.join(".config/nextest.toml"),
        "[profile.default]\nleak-timeout = { period = '100ms', result = 'fail' }\n",
    )
    .unwrap();

    let run = |env| -> Value {
        let output = run_output(&sample, env);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|why| {
            panic!("{why}: {}", crate::common::stderr(&output));
        })
    };
    let (path, home, rustup) = toolchain(&sample);
    let base_env = tools(&path, &home, &rustup);
    let record_env: Vec<_> = base_env.into_iter().chain(RECORD.iter().copied()).collect();
    let baseline = run(&base_env);
    let recorded = run(&record_env);
    for doc in [&baseline, &recorded] {
        assert_eq!(doc["cases"]["selected"], 3, "{doc}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc}");
        let failed = doc["failures"].as_array().unwrap();
        assert_eq!(failed.len(), 2, "{doc}");
        assert!(
            failed
                .iter()
                .any(|row| row["case"] == "fork-fixture a_times_out" && row["why"] == "timed_out")
        );
        let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert!(log.contains("b_leaks_a_child: leaked a descendant or output handle"));
    }
    let wire = receipt(&recorded);
    assert!(
        wire["cases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|case| { case["id"].as_str().unwrap().ends_with("c_passes") })
    );
}

#[test]
fn a_stale_passing_build_cannot_earn_a_case_record_for_changed_source() {
    let sample = project("#[test] fn checks_source() { assert_eq!(1, 1); }\n");
    let (path, home, rustup) = toolchain(&sample);
    let target = sample.dir.path().join("target");
    let build = target.join("units");
    let mut base_env = tools(&path, &home, &rustup).to_vec();
    base_env.extend([
        ("CARGO_TARGET_DIR", target.to_str().unwrap()),
        ("CARGO_BUILD_BUILD_DIR", build.to_str().unwrap()),
    ]);
    assert_eq!(run_with(&sample, 0, &base_env)["cases"]["passed"], 1);

    let source = sample.dir.path().join("src/lib.rs");
    let modified = source.metadata().unwrap().modified().unwrap();
    fs::write(
        &source,
        "#[test] fn checks_source() { assert_eq!(1, 2); }\n",
    )
    .unwrap();
    fs::File::open(&source)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    // With the original timestamp, ordinary Cargo still runs the previously built binary.
    assert_eq!(run_with(&sample, 0, &base_env)["cases"]["passed"], 1);

    let record_env: Vec<_> = base_env.into_iter().chain(RECORD.iter().copied()).collect();
    let doc = run_with(&sample, 1, &record_env);
    assert_eq!(doc["cases"]["failed"], 1);
    let wire = receipt(&doc);
    assert!(wire["cases"].as_array().unwrap().is_empty());
    assert_eq!(wire["executables"].as_array().unwrap().len(), 1);
}

#[test]
fn a_case_that_reads_a_peers_descriptor_metadata_change_has_no_record() {
    use std::os::unix::fs::PermissionsExt;
    let sample = project(
        r#"
        use std::{fs, os::unix::fs::PermissionsExt};
        #[test]
        fn a_changes_mode() {
            let file = fs::File::open("shared").unwrap();
            file.set_permissions(fs::Permissions::from_mode(0o644)).unwrap();
        }
        #[test]
        fn b_reads_mode() {
            assert_eq!(fs::metadata("shared").unwrap().permissions().mode() & 0o777, 0o644);
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(dir.join("shared"), b"data").unwrap();
    fs::set_permissions(dir.join("shared"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(dir.join("fastgate.toml"), format!("{TARGET}threads = 1\n")).unwrap();
    let (path, home, rustup) = toolchain(&sample);
    let env: Vec<_> = tools(&path, &home, &rustup)
        .into_iter()
        .chain(RECORD.iter().copied())
        .collect();
    let doc = run_with(&sample, 0, &env);
    assert_eq!(doc["cases"]["passed"], 2);
    let evidence = receipt(&doc);
    let cases = evidence["cases"].as_array().unwrap();
    assert!(cases.is_empty());
}

fn receipt(run: &Value) -> Value {
    let path = Path::new(run["targets"][0]["log"].as_str().unwrap());
    let log = fs::read_to_string(path).unwrap();
    let bytes = fs::read(path.with_extension("cases.json"))
        .unwrap_or_else(|why| panic!("missing case evidence: {why}\n{log}"));
    serde_json::from_slice(&bytes).unwrap()
}

fn assert_case(case: &Value, id: &str, own: &str, other: &str) {
    assert!(case["id"].as_str().unwrap().ends_with(id), "{case}");
    let questions = case["observation"]["questions"].as_array().unwrap();
    let read = |name: &str| {
        questions.iter().any(|q| {
            q["act"] == "open"
                && q["path"]
                    .as_str()
                    .is_some_and(|path| Path::new(path).ends_with(name))
        })
    };
    assert!(read(own));
    assert!(!read(other));
    let facts = case["facts"].as_array().unwrap();
    assert!(
        facts
            .iter()
            .any(|fact| fact[0] == "NEXTEST_RUN_ID" && fact[1] == "runner-set")
    );
    assert!(facts.iter().any(|fact| {
        fact[0] == "NEXTEST_TEST_NAME"
            && fact[1]
                .as_str()
                .is_some_and(|value| value.starts_with("sha256:"))
    }));
}
