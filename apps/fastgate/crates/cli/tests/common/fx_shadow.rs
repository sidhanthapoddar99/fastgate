//! Compare a forced-fresh verdict with the shape the native worker recorded beside it.

use super::Sample;
use fastgate_tree::{Label, Root};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fmt::Write, fs, os::unix::fs::symlink, path::Path, process::Command};

const APPLETS: &[&str] = &["cat", "find", "grep", "mktemp", "sed", "sort", "wc"];

pub fn path(sample: &Sample) -> String {
    format!(
        "{}/fixture-tools:/usr/bin:/bin",
        sample.home.path().display()
    )
}

pub fn enable(sample: &Sample) {
    let config = sample.home.path().join("fastgate/fastgate.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{base}\n[cache]\ntree = 'shadow'\n")).unwrap();
    // Use the same common shell operations without unrelated procfs or sysfs input.
    let busybox = Path::new("/usr/bin/busybox");
    let tools = sample.home.path().join("fixture-tools");
    fs::create_dir(&tools).unwrap();
    if busybox.is_file() {
        for name in APPLETS {
            symlink(busybox, tools.join(name)).unwrap();
        }
    }
}

pub fn prepare_compiler_outputs(sample: &Sample) {
    const CREATE: &str = r#"
#include <fcntl.h>
#include <unistd.h>

int main(int argc, char **argv) {
    for (int i = 1; i < argc; ++i) {
        int fd = open(argv[i], O_WRONLY | O_CREAT | O_EXCL, 0600);
        if (fd < 0 || close(fd) != 0) return 1;
    }
    return 0;
}
"#;
    let tools = sample.home.path().join("fixture-tools");
    let source = tools.join("fixture-create-artifacts.c");
    fs::write(&source, CREATE).unwrap();
    let output = Command::new("cc")
        .env("TMPDIR", &tools)
        .arg(&source)
        .arg("-o")
        .arg(tools.join("fixture-create-artifacts"))
        .output()
        .expect("compile the fixture's exclusive-output helper");
    assert!(output.status.success(), "{output:?}");
}

pub fn check_path(sample: &Sample, details: &Value, kind: &str, unit: &str, path: &str) {
    check_label(sample, details, kind, unit, Root::Checkout, path);
}

pub fn check_label(
    sample: &Sample,
    details: &Value,
    kind: &str,
    unit: &str,
    root: Root,
    path: &str,
) {
    let label = Label::new(root, path.as_bytes()).unwrap();
    let record = read_record(sample, details, kind, unit);
    let digest = label_digest(&label);
    let contains = record["label_digests"]
        .as_array()
        .is_some_and(|digests| digests.iter().any(|entry| entry == &digest));
    assert!(
        contains,
        "{unit} did not record {label}, keyable {}, refusal {}, labels {}",
        record["keyable"], record["refusal"], record["label_count"]
    );
    println!("{unit} recorded {label} in {}", record["shape_digest"]);
}

fn read_record(sample: &Sample, details: &Value, kind: &str, unit: &str) -> Value {
    let lease = details["lease"]
        .as_str()
        .unwrap_or_else(|| panic!("{unit} has no lane lease: {details}"));
    let runs = sample.home.path().join("fastgate/runs");
    let relative = Path::new(lease)
        .join("native-shadow")
        .join(kind)
        .join(format!("{unit}.json"));
    let paths: Vec<_> = fs::read_dir(&runs)
        .unwrap()
        .map(|entry| entry.unwrap().path().join(&relative))
        .filter(|path| path.is_file())
        .collect();
    let [path] = paths.as_slice() else {
        panic!("expected one record for {unit} in {runs:?}: {paths:?}");
    };
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn label_digest(label: &Label) -> String {
    let mut hash = Sha256::new();
    for field in [label.root().class().into_bytes(), label.path()] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}
