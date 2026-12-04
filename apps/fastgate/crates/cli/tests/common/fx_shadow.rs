//! Compare a forced-fresh verdict with the shape the native worker recorded beside it.

use super::Sample;
use fastgate_home::{CacheShare, Home, Located, ProjectId, Source};
use fastgate_tree::{Label, Root};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fmt::Write, fs, os::unix::fs::symlink, path::Path, process::Command};

const APPLETS: &[&str] = &["cat", "find", "grep", "mktemp", "sed", "sort", "wc"];

pub fn path(sample: &Sample) -> String {
    format!("{}:/usr/bin:/bin", tools(sample).display())
}

fn tools(sample: &Sample) -> std::path::PathBuf {
    sample.dir.path().join(".fastgate-settings/fixture-tools")
}

pub fn enable(sample: &Sample) {
    configure(sample, "shadow");
}

pub fn enable_reuse(sample: &Sample) {
    configure(sample, "on");
}

fn configure(sample: &Sample, mode: &str) {
    let config = sample.home.path().join("fastgate/fastgate.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{base}\n[cache]\ntree = '{mode}'\n")).unwrap();
    // Use the same common shell operations without unrelated procfs or sysfs input.
    let busybox = Path::new("/usr/bin/busybox");
    let tools = tools(sample);
    fs::create_dir(&tools).unwrap();
    if busybox.is_file() {
        for name in APPLETS {
            symlink(busybox, tools.join(name)).unwrap();
        }
    }
}

pub fn rustup_home(sample: &Sample) -> std::path::PathBuf {
    sample.dir.path().join(".fastgate-settings/rustup")
}

fn copy_fixture_toolchain(sample: &Sample) {
    let bin = "toolchains/1.100.1-test-fixture/bin";
    let source = sample.home.path().join(".rustup").join(bin);
    let target = rustup_home(sample).join(bin);
    fs::create_dir_all(&target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
}

pub fn cache_home(sample: &Sample) -> Home {
    Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap()
}

pub fn prepare_clippy(sample: &Sample, explicit_project: Option<&str>) {
    prepare_compiler_outputs(sample);
    let project = match explicit_project {
        Some(id) => ProjectId::explicit(id).unwrap(),
        None => {
            let common = sample.dir.path().join(".git").canonicalize().unwrap();
            ProjectId::from_git_common_dir(&common)
        }
    };
    let home = cache_home(sample);
    // Settle these cache ancestors with the other inputs. Leave Cargo's build root absent.
    for share in [CacheShare::Lint, CacheShare::Tree] {
        let (_directory, _written) = home.cache_dir(share, &project).unwrap();
    }
}

pub fn prepare_compiler_outputs(sample: &Sample) {
    copy_fixture_toolchain(sample);
    const CREATE: &str = r#"
#include <fcntl.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 5) return 1;
    for (int i = 1; i < argc; i += 2) {
        int fd = open(argv[i], O_WRONLY | O_CREAT | O_EXCL, 0600);
        if (fd < 0) return 1;
        size_t size = strlen(argv[i + 1]);
        if (write(fd, argv[i + 1], size) != (ssize_t)size || close(fd) != 0) return 1;
    }
    return 0;
}
"#;
    let tools = tools(sample);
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
