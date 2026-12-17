//! What a person or an agent reads when Cargo could not build the tests.

use super::project;
use crate::common::{self, Sample, commit, fixture};
use std::fs;

/// The plain text of a run of the whole project, and its exit code.
fn plain(sample: &Sample) -> (i32, String) {
    let home = sample.home.path().join("fastgate");
    let out = fixture::run(
        sample.dir.path(),
        &home,
        &["run", "rust"],
        &[common::LIGHT_JOBS],
    );
    (common::code(&out), common::stdout(&out))
}

#[test]
fn a_compile_error_is_in_the_plain_text_with_its_place() {
    let sample = project("pub fn a() -> u32 { \"no\" }\n#[test]\nfn t() { assert_eq!(a(), 1); }\n");
    let (code, text) = plain(&sample);
    assert_eq!(code, 1, "{text}");
    assert_eq!(
        text.matches("error[E0308]: mismatched types").count(),
        1,
        "{text}"
    );
    assert!(text.contains("src/lib.rs:1:21"), "{text}");
}

#[test]
fn a_project_without_a_lockfile_is_told_how_to_make_one() {
    let sample = project("#[test]\nfn t() {}\n");
    let root = sample.dir.path();
    fs::remove_file(root.join("Cargo.lock")).unwrap();
    commit(root, "no lockfile");
    let (code, text) = plain(&sample);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("cannot create the lock file"), "{text}");
    assert!(text.contains("next: cargo generate-lockfile"), "{text}");
    assert!(!root.join("Cargo.lock").exists(), "fastgate writes none");
}

#[test]
fn a_package_that_is_not_there_is_named_by_cargo() {
    let sample = project("#[test]\nfn t() {}\n");
    let config = sample.dir.path().join("fastgate.toml");
    let text = crate::common::project_text(&config).unwrap();
    crate::common::write_project(
        &config,
        text.replace("lib = true", "packages = ['fork-fixtur']"),
    )
    .unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 3, "{text}");
    assert!(
        text.contains("package ID specification `fork-fixtur`"),
        "{text}"
    );
}

#[test]
fn a_lockfile_that_misses_a_crate_is_told_how_to_mend_it() {
    let sample = project("#[test]\nfn t() {}\n");
    let root = sample.dir.path();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let extra = "[package]\nname = 'extra'\nversion = '0.1.0'\nedition = '2024'\n";
    fs::create_dir_all(root.join("extra/src")).unwrap();
    fs::write(root.join("extra/Cargo.toml"), extra).unwrap();
    fs::write(root.join("extra/src/lib.rs"), "").unwrap();
    let manifest = format!("{manifest}[dependencies]\nextra = {{ path = 'extra' }}\n");
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("next: cargo update --workspace\n"), "{text}");
}

/// Cargo and the compiler name files from the workspace's folder.
#[test]
fn a_place_in_a_nested_workspace_starts_at_the_projects_root() {
    let sample = project("#[test]\nfn t() {\n    panic!(\"no\");\n}\n");
    let root = sample.dir.path();
    fs::create_dir(root.join("core")).unwrap();
    for name in ["Cargo.toml", "Cargo.lock", "src"] {
        fs::rename(root.join(name), root.join("core").join(name)).unwrap();
    }
    let config = "[target.rust]\nrunner = 'rust'\nlib = true\nmanifest = 'core/Cargo.toml'\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("\nnext: fix core/src/lib.rs:3:5\n"), "{text}");
    fs::write(root.join("core/src/lib.rs"), "fn a() -> u32 { \"no\" }\n").unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 1, "{text}");
    let place = "\nnext: fix core/src/lib.rs:1:17\n";
    assert!(text.contains(place), "{text}");
    // The manifest of a member is no guide to the workspace's folder. The lockfile is.
    fs::create_dir_all(root.join("core/member/src")).unwrap();
    fs::rename(
        root.join("core/src/lib.rs"),
        root.join("core/member/src/lib.rs"),
    )
    .unwrap();
    fs::rename(
        root.join("core/Cargo.toml"),
        root.join("core/member/Cargo.toml"),
    )
    .unwrap();
    let members = "[workspace]\nmembers = ['member']\nresolver = '3'\n";
    fs::write(root.join("core/Cargo.toml"), members).unwrap();
    let config = config.replace("core/Cargo", "core/member/Cargo");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 1, "{text}");
    let place = "\nnext: fix core/member/src/lib.rs:1:17\n";
    assert!(text.contains(place), "{text}");
}

/// Where rustup keeps its proxies, `None` on a machine without rustup.
fn rustup_proxies() -> Option<std::path::PathBuf> {
    let cargo_home = std::env::var_os("CARGO_HOME").map(std::path::PathBuf::from);
    let bin = cargo_home.or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))?;
    let bin = bin.join("bin");
    bin.join("rustup").is_file().then_some(bin)
}

#[test]
fn a_pinned_toolchain_that_is_not_installed_is_named_and_never_fetched() {
    let Some(proxies) = rustup_proxies() else {
        return;
    };
    let sample = project("#[test]\nfn t() {}\n");
    let root = sample.dir.path();
    let pin = "[toolchain]\nchannel = '1.61.0'\n";
    fs::write(root.join("rust-toolchain.toml"), pin).unwrap();
    commit(root, "pin a toolchain this machine lacks");
    // A rustup home with no toolchain, and a server no fetch can reach.
    let rustup = tempfile::tempdir().unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    let (mut command, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    command
        .args(["run", "rust"])
        .env_remove("RUSTUP_TOOLCHAIN")
        .env("PATH", format!("{}:{path}", proxies.display()))
        .env("RUSTUP_HOME", rustup.path())
        .env("RUSTUP_DIST_SERVER", "http://127.0.0.1:9")
        .env("RUSTUP_UPDATE_ROOT", "http://127.0.0.1:9/rustup");
    let out = command.output().expect("the binary runs");
    let text = common::stdout(&out);
    assert_eq!(common::code(&out), 3, "{text}");
    assert!(text.contains("toolchain '1.61.0"), "{text}");
    assert!(text.contains("is not installed"), "{text}");
    let fetched: Vec<_> = fs::read_dir(rustup.path()).unwrap().flatten().collect();
    assert!(
        fetched.is_empty(),
        "rustup tried a fetch: {fetched:?}\n{text}"
    );
}
