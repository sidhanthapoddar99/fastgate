//! Private homes, admissions and tool shims for CLI integration fixtures.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DISK_RESERVE: &str = "reserve:\n  disk-floor: 0KiB\n";

/// Fixtures that exercise disk policy supply their own config before this runs.
pub(crate) fn configure_home(home: &Path) {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .expect("fixture home");
    let config = home.join("fastgate.yaml");
    if !config.exists() {
        let _ = fastgate_base::fs::atomic::create_new(&config, DISK_RESERVE.as_bytes())
            .expect("fixture disk reserve");
    }
}

pub(crate) fn lock(root: &Path, name: &str) {
    std::fs::write(
        root.join("Cargo.lock"),
        format!("version = 4\n\n[[package]]\nname = '{name}'\nversion = '0.1.0'\n"),
    )
    .expect("fixture lockfile");
}

/// Runs fastgate with its own home and scratch. Keep the Rust tool directories available for
/// Cargo, and drop inherited fastgate settings apart from the guard's.
pub(crate) fn run(dir: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let (mut cmd, _runtime) = command(dir, home);
    cmd.args(args)
        .envs(env.iter().copied())
        .output()
        .expect("the binary runs")
}

/// [`run`], and the JSON document and exit code it ended with.
#[track_caller]
pub(crate) fn run_json(
    dir: &Path,
    home: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> (serde_json::Value, i32) {
    super::document(&run(dir, home, args, env))
}

/// Ask the launcher to report counter access details while the process
/// still exists. A golden diff may show only the first few lines of JSON.
pub(crate) fn run_example(sample: &super::Sample, args: &[&str], env: &[(&str, &str)]) -> Output {
    if !args.contains(&"--write-cap") {
        return sample.run_env(args, env);
    }
    let mut env = env.to_vec();
    let dir = runtime();
    let facts = dir.path().join("write-counter");
    env.push(("FG_TEST_WRITE_COUNTER_FACTS", facts.to_str().unwrap()));
    let output = sample.run_env(args, &env);
    if !output.status.success() {
        let report = std::fs::read_to_string(facts)
            .unwrap_or_else(|why| format!("no write-counter snapshot: {why}"));
        eprintln!(
            "{report}\n{}\n{}",
            super::stdout(&output),
            super::stderr(&output)
        );
    }
    output
}

/// /proc/self/io can be readable when another process's counters are
/// private. Hold a child at stdin so its exit cannot explain a missing file.
pub(crate) fn readable_write_counter(test: &str) -> bool {
    use std::io::{ErrorKind, Write};
    let mut child = Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("start a write counter probe");
    let path = format!("/proc/{}/io", child.id());
    let read = std::fs::read_to_string(&path);
    // Waiting closes the pipe and lets cat finish.
    assert!(child.wait().expect("reap the probe").success());
    let why = match read {
        Ok(rows) => {
            let mut counters = rows
                .lines()
                .filter_map(|row| row.strip_prefix("write_bytes:"));
            if let Some(value) = counters.next() {
                value
                    .trim()
                    .parse::<u64>()
                    .expect("a numeric write counter");
                assert!(counters.next().is_none(), "duplicate write counter");
                return true;
            }
            "write_bytes is absent".to_owned()
        }
        Err(e) if matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::NotFound) => {
            e.to_string()
        }
        Err(e) => panic!("reading {path}: {e}"),
    };
    // The test harness normally captures eprintln! on successful tests.
    writeln!(
        std::io::stderr(),
        "skipped {test}: needs a readable write counter ({path}: {why})"
    )
    .expect("report a skipped write-cap check");
    false
}

pub(crate) fn runtime() -> tempfile::TempDir {
    fastgate_exec::scratch::fixture_runtime()
}

pub(crate) fn command(dir: &Path, home: &Path) -> (Command, tempfile::TempDir) {
    let runtime = runtime();
    (command_in(dir, home, runtime.path()), runtime)
}

/// [`command`] with its queue and scratch in `runtime`.
pub(crate) fn command_in(dir: &Path, home: &Path, runtime: &Path) -> Command {
    configure_home(home);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fastgate"));
    cmd.current_dir(dir);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if (k.starts_with("FASTGATE_") && k != "FASTGATE_GUARD") || k.starts_with("FIXTURE_") {
            cmd.env_remove(&k);
        }
    }
    // A CI server keeps no cores free, so the same test would get other threads there.
    for name in fastgate_base::starter::CI {
        cmd.env_remove(name);
    }
    // Two samples with a crate of the same name would overwrite each other's programs in it.
    cmd.env_remove("CARGO_TARGET_DIR");
    cmd.envs(tool_homes()).envs(super::NO_NETWORK);
    // A sample below the build folder also lies below this checkout, whose `.mise.toml` is not trusted
    // in the sample's home. mise then answers nothing, on a machine where any usual program is a shim.
    cmd.env("MISE_CEILING_PATHS", env!("CARGO_TARGET_TMPDIR"));
    cmd.env("HOME", home)
        .env("FASTGATE_HOME", home)
        .env("FASTGATE_PRIVATE_QUEUE", runtime)
        .env("FG_TEST_RUNTIME", super::scratch_runtime(runtime))
        .envs(super::form::machine(dir));
    if let Ok(me) = fastgate_base::process::Identity::this() {
        cmd.env("FG_TEST_OWNER", format!("{}:{}", me.pid, me.birth.number()));
    }
    super::fixture_admission(&mut cmd);
    cmd
}

/// Use installed tools when the fixture changes HOME.
pub(crate) fn tool_homes() -> Vec<(&'static str, std::ffi::OsString)> {
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };
    let mise_data = std::env::var_os("XDG_DATA_HOME")
        .map_or_else(|| home.join(".local/share"), PathBuf::from)
        .join("mise");
    [
        ("CARGO_HOME", home.join(".cargo")),
        ("RUSTUP_HOME", home.join(".rustup")),
        ("MISE_DATA_DIR", mise_data),
    ]
    .into_iter()
    .map(|(key, default)| {
        (
            key,
            std::env::var_os(key).unwrap_or_else(|| default.into_os_string()),
        )
    })
    .collect()
}

/// [`shim`] for Cargo.
pub(crate) fn cargo_shim(folder: &Path, body: &str) -> String {
    shim(folder, "cargo", body)
}

/// A `PATH` whose `tool` runs `body` first, with the real tool as `$real` and the tool's own
/// arguments as `"$@"`, then hands over to the real tool.
pub(crate) fn shim(folder: &Path, tool: &str, body: &str) -> String {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join(tool))
        .find(|p| p.is_file())
        .expect("the tool on PATH");
    let bin = folder.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = format!(
        "#!/bin/sh\nreal='{}'\n{body}\nexec \"$real\" \"$@\"\n",
        real.display()
    );
    let shim = bin.join(tool);
    super::write_script(&shim, &script);
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}:{path}", bin.display())
}

/// A setup step with a client outside the checkout. Changing the image changes
/// the service response without changing the command, the test or its files.
pub(crate) fn container_step(dir: &Path) -> String {
    let client = dir.join("docker");
    super::write_script(
        &client,
        r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "$1" in
  run) cp image response ;;
  image) test "$2" = inspect && cat image ;;
  *) exit 2 ;;
esac
"#,
    );
    std::fs::write(dir.join("image"), "good").unwrap();
    format!(
        "[step.service]\ncommand = ['{}', 'run', 'fixture:1']\n",
        client.display()
    )
}
