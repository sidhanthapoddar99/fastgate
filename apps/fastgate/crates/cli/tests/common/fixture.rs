//! A Cargo workspace whose test programs collide, for running the nextest runner end to end: a
//! library and a binary both named `foo`, `tests/foo.rs` beside them, an example and a bench with
//! tests, and a test program whose own harness names its tests with `/`, `(`, `.`, `,` and spaces,
//! which no `#[test]` function can.
//!
//! It is written to a fixed folder under Cargo's temporary folder for tests, so its build stays
//! warm across test processes and runs. It is a git repository of its own, so fastgate takes it
//! as its own checkout.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod initialization;

const WORKSPACE_OVERRIDE: &str = "FG_TEST_NEXTEST_FIXTURE_ROOT";
pub const DISK_RESERVE: &str = "[reserve]\ndisk-floor = '0KiB'\n";

/// Fixtures that exercise disk policy supply their own config before this runs.
pub fn configure_home(home: &Path) {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .expect("fixture home");
    let config = home.join("fastgate.toml");
    if !config.exists() {
        let _ = fastgate_home::atomic::create_new(&config, DISK_RESERVE.as_bytes())
            .expect("fixture disk reserve");
    }
}

/// Every case the fixture holds, as nextest names it: the binary ID, a space, the test.
pub const CASES: &[&str] = &[
    "foo tests::works",
    "foo tests::slow",
    "foo::bin/foo tests::works",
    "foo::foo works",
    "foo::example/ex works",
    "foo::bench/bn works",
    "foo::odd a/b",
    "foo::odd call(1)",
    "foo::odd v1.2",
    "foo::odd x,y",
    "foo::odd with space",
];

const FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        r#"[workspace]

[package]
name = "foo"
version = "0.1.0"
edition = "2021"
publish = false

[[example]]
name = "ex"
test = true

[[bench]]
name = "bn"
test = true

[[test]]
name = "odd"
harness = false
"#,
    ),
    (
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = 'foo'\nversion = '0.1.0'\n",
    ),
    (
        "src/lib.rs",
        r#"#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        assert!(std::env::var("FIXTURE_FAIL").as_deref() != Ok("lib"), "the library failed");
    }

    #[test]
    fn slow() {
        let ms: u64 = std::env::var("FIXTURE_SLOW_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}
"#,
    ),
    (
        "src/main.rs",
        r#"fn main() {}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        assert!(std::env::var("FIXTURE_FAIL").as_deref() != Ok("bin"), "the binary failed");
    }
}
"#,
    ),
    (
        "tests/foo.rs",
        r#"#[test]
fn works() {
    assert!(std::env::var("FIXTURE_FAIL").as_deref() != Ok("test"), "the test failed");
}
"#,
    ),
    ("examples/ex.rs", "fn main() {}\n\n#[test]\nfn works() {}\n"),
    ("benches/bn.rs", "#[test]\nfn works() {}\n"),
    (
        "tests/odd.rs",
        r#"//! A harness of its own, speaking the part of libtest's protocol nextest uses.

const NAMES: &[&str] = &["a/b", "call(1)", "v1.2", "x,y", "with space"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            for n in NAMES {
                println!("{n}: test");
            }
        }
        return;
    }
    let name = args.iter().find(|a| !a.starts_with("--")).expect("a test name");
    assert!(NAMES.contains(&name.as_str()), "unknown test {name}");
    if std::env::var("FIXTURE_FAIL").as_deref() == Ok(name.as_str()) {
        eprintln!("{name} failed");
        std::process::exit(101);
    }
}
"#,
    ),
    (
        "fastgate.toml",
        r#"[defaults]
rust-runner = "nextest"
[target.all]
runner = "rust"
manifest = "Cargo.toml"
"#,
    ),
    (".gitignore", "/target\n/.git-fixture-home\n"),
];

/// The fixture's folder, initialized once even when different test processes start together.
pub fn workspace() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os(WORKSPACE_OVERRIDE)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
        write(&base)
    })
    .clone()
}

fn write(base: &Path) -> PathBuf {
    std::fs::create_dir_all(base).expect("Cargo's fixture parent");
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(base.join("nextest-fixture.lock"))
        .expect("open the fixture initialization lock");
    lock.lock().expect("lock the fixture across test processes");
    let dir = base.join("nextest-fixture");
    let ready = base.join("nextest-fixture.ready");
    if std::fs::read(&ready).is_ok_and(|bytes| bytes == b"ready\n") && initialized(&dir) {
        return dir;
    }
    if let Err(error) = std::fs::remove_file(&ready)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        panic!(
            "cannot remove the fixture readiness marker {}: {error}",
            ready.display()
        );
    }
    write_and_commit(&dir);
    std::fs::write(ready, b"ready\n").expect("publish the committed fixture");
    dir
}

fn initialized(dir: &Path) -> bool {
    dir.join(".git/HEAD").is_file()
        && FILES.iter().all(|(name, text)| {
            std::fs::read(dir.join(name)).is_ok_and(|bytes| bytes == text.as_bytes())
        })
}

fn write_and_commit(dir: &Path) {
    for (name, text) in FILES {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(*text) {
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
        }
    }
    if !dir.join(".git/HEAD").is_file() {
        super::git(dir, &["init", "-q", "-b", "main"]);
    }
    let status = super::git_command(dir, &["status", "--porcelain"])
        .output()
        .expect("git runs");
    assert!(
        status.status.success(),
        "git could not read the fixture status"
    );
    if !status.stdout.is_empty() {
        super::git(dir, &["add", "-A"]);
        super::git(dir, &["commit", "-q", "-m", "fixture"]);
    }
}

pub fn lock(root: &Path, name: &str) {
    std::fs::write(
        root.join("Cargo.lock"),
        format!("version = 4\n\n[[package]]\nname = '{name}'\nversion = '0.1.0'\n"),
    )
    .expect("fixture lockfile");
}

/// Runs fastgate with its own home and scratch. Keep the Rust tool directories available for
/// nextest, and drop inherited fastgate and landing settings apart from the guard's.
pub fn run(dir: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let (mut cmd, _runtime) = command(dir, home);
    cmd.args(args)
        .envs(env.iter().copied())
        .output()
        .expect("the binary runs")
}

pub fn command(dir: &Path, home: &Path) -> (Command, tempfile::TempDir) {
    configure_home(home);
    let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fastgate"));
    cmd.current_dir(dir).env_remove("CTL_MERGE");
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
pub fn tool_homes() -> Vec<(&'static str, std::ffi::OsString)> {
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
pub fn cargo_shim(folder: &Path, body: &str) -> String {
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
