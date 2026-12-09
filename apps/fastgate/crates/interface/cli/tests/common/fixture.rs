//! Private homes, admissions and tool shims for CLI integration fixtures.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub(crate) const DISK_RESERVE: &str = "[reserve]\ndisk-floor = '0KiB'\n";

/// Fixtures that exercise disk policy supply their own config before this runs.
pub(crate) fn configure_home(home: &Path) {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .expect("fixture home");
    let config = home.join("fastgate.toml");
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

pub(crate) fn command(dir: &Path, home: &Path) -> (Command, tempfile::TempDir) {
    configure_home(home);
    let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fastgate"));
    cmd.current_dir(dir);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if (k.starts_with("FASTGATE_") && k != "FASTGATE_GUARD") || k.starts_with("FIXTURE_") {
            cmd.env_remove(&k);
        }
    }
    cmd.envs(tool_homes());
    cmd.env("HOME", home)
        .env("FASTGATE_HOME", home)
        .env("FASTGATE_PRIVATE_QUEUE", runtime.path())
        .env("FG_TEST_RUNTIME", super::scratch_runtime(runtime.path()));
    super::fixture_admission(&mut cmd);
    (cmd, runtime)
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

/// A `PATH` whose `cargo` runs `body` first, with the real cargo as `$real` and Cargo's own
/// arguments as `"$@"`, then hands over to the real cargo.
pub(crate) fn cargo_shim(folder: &Path, body: &str) -> String {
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
