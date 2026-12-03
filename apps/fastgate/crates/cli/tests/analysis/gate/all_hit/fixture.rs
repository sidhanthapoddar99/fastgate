use super::super::{CONFIG, configure};
use crate::common::{LIGHT_JOBS, Sample, code, fx_shadow, git, warm::until_hit};
use fastgate_tree::Digest;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TSC: &str = r#"
case "$1" in --version) echo 'Version 7.0.2'; exit 0 ;; esac
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
read -r source < a.ts || exit 2
printf '%s\n' "$PWD/a.ts"
"#;

pub(super) fn project(hook: bool) -> Sample {
    let sample = configure(Sample::in_target_dir());
    let root = sample.dir.path();
    let ruff = include_str!("../../../../../lint/tests/fakes/ruff.sh")
        .lines()
        .filter(|line| !line.contains("calls.log") && !line.contains("import foo"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            r#"grep -q "$word" "$f" && hit=1"#,
            r#"read -r source < "$f" && [ "$source" = "$word" ] && hit=1"#,
        );
    let mut config = CONFIG
        .replace(r#"paths = ["lint.py"]"#, r#"paths = ["*.py"]"#)
        .replace(
            r#"command = ["/bin/sh", "-c", "test \"$(cat verdict.txt)\" = pass"]"#,
            r#"command = ["/bin/sh", "./verify-suite"]"#,
        );
    if hook {
        config.insert_str(0, "gate-check = ['/bin/sh', './verify-hook']\n");
        fs::write(root.join("verify-hook"), HOOK).unwrap();
    }
    for (path, value) in [
        ("fastgate.toml", config.as_str()),
        ("app/ruff", &ruff),
        ("app/tsc", TSC),
        ("app/other.py", "other = 1\n"),
        (
            "verify-suite",
            "read -r verdict < verdict.txt && [ \"$verdict\" = pass ]\n",
        ),
    ] {
        fs::write(root.join(path), value).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "declare recordable gate tools"]);
    fx_shadow::enable_reuse(&sample);
    sample
}

const HOOK: &str = r#"
printf 'gate hook saw %s\n%s\n' "$FASTGATE_GATE_MODE" "$FASTGATE_GATE_BASE"
[ ! -f .git/refuse-hook ] || exit 7
"#;

pub(super) fn run(sample: &Sample, flags: &[&str], expected: i32) -> Value {
    run_env(sample, flags, expected, &[])
}

pub(super) fn run_env(
    sample: &Sample,
    flags: &[&str],
    expected: i32,
    extra: &[(&str, &str)],
) -> Value {
    let (doc, out) = gate_output(sample, flags, extra);
    assert_eq!(code(&out), expected, "{doc}");
    assert_eq!(doc["exit_code"], expected, "{doc}");
    doc
}

pub(super) fn gate_output(
    sample: &Sample,
    flags: &[&str],
    extra: &[(&str, &str)],
) -> (Value, Output) {
    let path = fx_shadow::path(sample);
    let args = [&["gate"][..], flags].concat();
    let env = [&environment(&path)[..], extra].concat();
    sample.json_with_closed_inheritance(&args, &env)
}

pub(super) fn cache(doc: &Value, rung: usize) -> &Value {
    let target = ["app-lint", "app-types", "app-tests"][rung];
    doc["rungs"][rung]["details"]["cache"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|note| note["target"] == target)
        .unwrap_or_else(|| panic!("no cache note for {target}: {doc}"))
}

pub(super) fn warm(sample: &Sample, flags: &[&str]) -> Value {
    until_hit(
        sample,
        &[],
        || run(sample, flags, 0),
        |doc| (0..3).all(|rung| cache(doc, rung)["decision"] == "hit"),
    )
}

fn environment(path: &str) -> [(&str, &str); 3] {
    [
        LIGHT_JOBS,
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("PATH", path),
    ]
}

pub(super) fn traced(sample: &Sample, flags: &[&str]) -> (Value, String) {
    let (doc, calls) = trace_gate(sample, flags, 0, ["-f", "-e", "trace=execve"]);
    assert!(calls.contains("execve("));
    (doc, calls)
}

pub(super) fn interrupt_validation(sample: &Sample, flags: &[&str]) -> (Value, String) {
    let mut trace: Vec<OsString> = [
        "-e",
        "trace=pread64",
        "-e",
        "inject=pread64:signal=SIGINT:when=1",
    ]
    .map(Into::into)
    .into();
    let home = sample.home.path().join("fastgate");
    let paths = cache_files(sample).into_keys().filter(|path| {
        path.extension().is_some_and(|ext| ext == "seg")
            && path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "seg")
    });
    for segment in paths {
        trace.extend(["-P".into(), home.join(segment).into_os_string()]);
    }
    assert!(trace.len() > 4, "the warm fixture has no pass segments");
    trace_gate(sample, flags, 130, trace)
}

fn trace_gate(
    sample: &Sample,
    flags: &[&str],
    expected: i32,
    strace: impl IntoIterator<Item: AsRef<OsStr>>,
) -> (Value, String) {
    let trace = sample.views.path().join("gate.trace");
    let fixture = sample.command();
    let path = fx_shadow::path(sample);
    let out = Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import subprocess, sys; sys.exit(subprocess.call(sys.argv[1:], close_fds=True))",
            "/usr/bin/strace",
        ])
        .args(strace)
        .arg("-o")
        .arg(&trace)
        .arg(fixture.get_program())
        .arg("gate")
        .args(flags)
        .arg("--json")
        .current_dir(sample.dir.path())
        .env_clear()
        .envs(
            fixture
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        )
        .envs(environment(&path))
        .output()
        .unwrap();
    assert_eq!(
        code(&out),
        expected,
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let doc = serde_json::from_slice(&out.stdout).unwrap();
    let calls = fs::read_to_string(trace).unwrap();
    (doc, calls)
}

pub(super) fn queue_logs(sample: &Sample) -> BTreeSet<PathBuf> {
    queue_folders(sample, &sample.home.path().join("fastgate/queue"))
        .into_iter()
        .flat_map(|root| fs::read_dir(root.join("output")).into_iter().flatten())
        .map(|entry| entry.unwrap().path())
        .collect()
}

pub(super) fn queue_sequence(sample: &Sample) -> u64 {
    queue_folders(sample, &sample.runtime().join("fastgate/queue"))
        .into_iter()
        .filter_map(|root| match fs::read_to_string(root.join("seq")) {
            Ok(text) => Some(text.parse::<u64>().unwrap()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("read {} registration count: {error}", root.display()),
        })
        .sum()
}

fn queue_folders(sample: &Sample, base: &Path) -> BTreeSet<PathBuf> {
    let live = sample.runtime().join("fastgate/queue");
    [base, &live]
        .into_iter()
        .flat_map(|base| ["v1", "v2", "v3"].map(|version| base.join(version)))
        .collect()
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Stamp(i64, i64, Option<Digest>);

pub(super) fn cache_files(sample: &Sample) -> BTreeMap<PathBuf, Stamp> {
    let home = sample.home.path().join("fastgate");
    let mut files = BTreeMap::new();
    inspect(&home.join("cache"), &home, &mut files);
    for file in fs::read_dir(&home).unwrap() {
        let file = file.unwrap();
        if file.file_name().to_string_lossy().starts_with("store-v") {
            inspect(&file.path(), &home, &mut files);
        }
    }
    files
}

fn inspect(path: &Path, home: &Path, files: &mut BTreeMap<PathBuf, Stamp>) {
    let stat = fs::symlink_metadata(path).unwrap();
    let digest = stat.is_file().then(|| Digest::of(&fs::read(path).unwrap()));
    files.insert(
        path.strip_prefix(home).unwrap().into(),
        Stamp(stat.ctime(), stat.ctime_nsec(), digest),
    );
    if stat.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            inspect(&entry.unwrap().path(), home, files);
        }
    }
}
