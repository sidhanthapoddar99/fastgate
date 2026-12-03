use super::{CONFIG, Sample, fixture, gate, guard_off};
use std::{fs, path::Path};

#[test]
fn an_unrelated_broken_output_does_not_block_the_next_gate_target() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let external = tempfile::tempdir().unwrap();
    let output = external.path().join("first-target");
    configure(&sample, &output, None);
    let report = gate(&sample, &["--all", "--no-cache"], 0);
    assert!(
        !super::delta_git::maintenance_scheduled(&sample),
        "--no-cache scheduled store maintenance"
    );
    let targets = &report["rungs"][2]["details"]["targets"];
    assert_eq!(targets[0]["name"], "first", "{report}");
    assert_eq!(targets[1]["name"], "second", "{report}");
    assert_eq!(targets[0]["status"], "passed", "{report}");
    assert_eq!(targets[1]["status"], "passed", "{report}");
    assert!(!output.exists() && output.is_symlink());
}

#[test]
fn an_unrelated_broken_output_does_not_block_a_sibling_part() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let external = tempfile::tempdir().unwrap();
    let output = external.path().join("first-part");
    configure(&sample, &output, Some("combined"));
    let report = gate(&sample, &["--all", "--rerun"], 0);
    let target = &report["rungs"][2]["details"]["targets"][0];
    assert_eq!(target["name"], "combined", "{report}");
    let parts = &target["parts"];
    assert_eq!(parts[0]["name"], "first", "{report}");
    assert_eq!(parts[1]["name"], "second", "{report}");
    assert_eq!(parts[0]["status"], "passed", "{report}");
    assert_eq!(parts[1]["status"], "passed", "{report}");
    assert!(!output.exists() && output.is_symlink());
}

fn configure(sample: &Sample, output: &Path, parent: Option<&str>) {
    fs::create_dir(output).unwrap();
    fs::write(
        sample.home.path().join("fastgate/fastgate.toml"),
        "[reserve]\ndisk-floor = '1KiB'\n",
    )
    .unwrap();
    let (group, selection) = parent.map_or((String::new(), ""), |name| {
        (
            format!("[target.{name}]\nrunner = 'parts'\nparts = ['first', 'second']\n"),
            "selection = 'opt-in'",
        )
    });
    let (_, native) = CONFIG.split_once("[target.app-lint]").unwrap();
    let native = native.replace(
        "follows = [\"app-tests\"]",
        &format!("follows = ['{}']", parent.unwrap_or("first")),
    );
    let config = format!(
        r#"
[share]
memory = "1GiB"
cpu = "1"

{group}
[target.first]
{selection}
runner = "command"
threads = 1
command = ["/bin/sh", "-ec", 'mv "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR.saved"; ln -s "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR"']
env = {{ CARGO_TARGET_DIR = {output:?} }}

[target.second]
{selection}
runner = "command"
threads = 1
command = ["/bin/true"]

[target.app-lint]{native}
"#
    );
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
}
