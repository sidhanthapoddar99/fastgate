use super::{prepare, run};
use crate::common::{Sample, code};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const DRIVER: &str = "#!/bin/sh\nexec cc \"$@\"\n";

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn an_unchanged_configured_linker_hits_but_changed_wrapper_bytes_miss() {
    let fixture = Sample::new();
    let linker = configure(&fixture, DRIVER);
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");

    fs::write(&linker, format!("{DRIVER}# changed linker script\n")).unwrap();
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");
}

#[test]
#[ignore = "requires the user systemd manager and the pinned Wild linker"]
fn the_workspace_wild_wrapper_can_reuse_a_pass() {
    let fixture = Sample::new();
    let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cargo/linker.sh");
    configure(&fixture, &fs::read_to_string(wrapper).unwrap());
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn a_missing_or_unreadable_linker_cannot_credit_a_saved_result() {
    let fixture = Sample::new();
    let linker = configure(&fixture, DRIVER);
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");

    fs::set_permissions(&linker, fs::Permissions::from_mode(0o111)).unwrap();
    assert_unkeyable(&fixture);
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o755)).unwrap();
    assert_pass(&fixture, "hit");

    fs::remove_file(linker).unwrap();
    assert_unkeyable(&fixture);
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn changing_a_linker_found_through_a_wrappers_search_directory_misses() {
    let fixture = Sample::new();
    let search = fixture.dir.path().join("target/link-tools/search");
    let driver = format!("#!/bin/sh\nexec cc -B '{}/' \"$@\"\n", search.display());
    configure(&fixture, &driver);
    fs::create_dir(&search).unwrap();
    let tool = search.join("ld.lld");
    let delegate = "#!/bin/sh\nexec /usr/bin/ld \"$@\"\n";
    executable(&tool, delegate);
    fs::hard_link(&tool, search.join("ld")).unwrap();
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");

    fs::write(tool, format!("{delegate}# changed search entry\n")).unwrap();
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn a_wrapper_that_chooses_its_linker_at_runtime_refuses_reuse() {
    let fixture = Sample::new();
    let linker = configure(&fixture, DRIVER);
    assert_pass(&fixture, "miss");
    assert_pass(&fixture, "hit");

    fs::write(linker.with_file_name("driver-choice"), "cc\n").unwrap();
    fs::write(
        linker,
        "#!/bin/sh\ndriver=$(cat target/link-tools/driver-choice)\nexec \"$driver\" \"$@\"\n",
    )
    .unwrap();
    assert_unkeyable(&fixture);
}

fn configure(fixture: &Sample, driver: &str) -> PathBuf {
    prepare(fixture, "cargo-test");
    let root = fixture.dir.path();
    let cargo = root.join(".cargo");
    fs::create_dir(&cargo).unwrap();
    fs::write(
        cargo.join("config.toml"),
        "[target.'cfg(unix)']\nlinker = './target/link-tools/linker'\n",
    )
    .unwrap();
    // Keep the tools in Cargo's ignored directory so they enter the key through linker resolution.
    let tools = root.join("target/link-tools");
    fs::create_dir_all(&tools).unwrap();
    let linker = tools.join("linker");
    executable(&linker, driver);
    linker
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn assert_pass(fixture: &Sample, decision: &str) {
    let (doc, out) = configured_run(fixture);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], decision, "{doc}");
}

fn assert_unkeyable(fixture: &Sample) {
    let (doc, _) = configured_run(fixture);
    assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
}

fn configured_run(fixture: &Sample) -> (serde_json::Value, std::process::Output) {
    let installed = std::env::var_os("PATH").unwrap();
    let search = std::env::join_paths(
        std::env::split_paths(&installed)
            .filter(|path| path.is_absolute() && !fastgate_observe::forbidden(path)),
    )
    .unwrap();
    run(fixture, "--cache", &[("PATH", search.to_str().unwrap())])
}
