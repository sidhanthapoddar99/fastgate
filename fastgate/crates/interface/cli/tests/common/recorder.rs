//! A `cargo` that records the calls fastgate makes, and the reading of what it recorded.

use super::fixture;
use std::path::PathBuf;

/// Puts each call that builds tests, runs doctests or asks for metadata in its own folder: its
/// `args`, its `cargo_incremental` variable, and a copy of its `config.toml` when it names one. A
/// build runs with `-v`, and its folder also holds its `stdout` and `stderr`.
pub(crate) struct Recorder {
    tools: tempfile::TempDir,
    path: String,
}

impl Recorder {
    pub(crate) fn new() -> Self {
        let tools = tempfile::tempdir().expect("tools");
        let script = format!(
            r#"
kind=
config=
previous=
for arg in "$@"; do
    if [ "$previous" = --config ]; then config=$arg; fi
    case "$1 $arg" in
        'test --no-run') kind=build ;;
        'test --doc') kind=docs ;;
        'metadata metadata') kind=metadata ;;
    esac
    previous=$arg
done
if [ -n "$kind" ]; then
    capture=$(mktemp -d '{}'/"$kind.XXXXXX") || exit 1
    if [ -n "$config" ]; then cp "$config" "$capture/config.toml" || exit 1; fi
    printf '%s\n' "$*" > "$capture/args"
    printf '%s\n' "${{CARGO_INCREMENTAL-<unset>}}" > "$capture/cargo_incremental"
fi
if [ "$kind" = build ]; then
    "$real" "$@" -v > "$capture/stdout" 2> "$capture/stderr"
    status=$?
    cat "$capture/stdout"
    cat "$capture/stderr" >&2
    exit "$status"
fi
"#,
            tools.path().display()
        );
        let path = fixture::cargo_shim(tools.path(), &script);
        Self { tools, path }
    }

    /// The variables that make fastgate call this `cargo`.
    pub(crate) fn env(&self) -> [(&str, &str); 1] {
        [("PATH", &self.path)]
    }

    /// The folder of each recorded call of `kind`: `build`, `docs` or `metadata`.
    pub(crate) fn calls(&self, kind: &str) -> Vec<PathBuf> {
        let prefix = format!("{kind}.");
        std::fs::read_dir(self.tools.path())
            .expect("the recorded calls")
            .map(|entry| entry.expect("a recorded call"))
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .map(|entry| entry.path())
            .collect()
    }

    /// The file `name` of each recorded call of `kind`.
    #[track_caller]
    pub(crate) fn read(&self, kind: &str, name: &str) -> Vec<String> {
        let read = |call: PathBuf| std::fs::read_to_string(call.join(name)).expect("its file");
        self.calls(kind).into_iter().map(read).collect()
    }

    /// The folder of the one build there was.
    #[track_caller]
    pub(crate) fn build(&self) -> PathBuf {
        let mut builds = self.calls("build");
        assert_eq!(builds.len(), 1, "{builds:?}");
        builds.remove(0)
    }

    /// The compiler calls that the builds printed.
    #[track_caller]
    pub(crate) fn rustc_lines(&self) -> Vec<String> {
        let builds = self.read("build", "stderr");
        assert!(!builds.is_empty(), "at least one recorded Cargo build");
        builds
            .iter()
            .flat_map(|text| text.lines())
            .filter(|line| line.contains("--crate-name "))
            .map(str::to_owned)
            .collect()
    }
}

/// The compiler calls for the crate `name`.
pub(crate) fn crate_lines<'a>(lines: &'a [String], name: &str) -> Vec<&'a str> {
    let needle = format!("--crate-name {name} ");
    let lines = lines.iter().map(String::as_str);
    lines.filter(|line| line.contains(&needle)).collect()
}

/// The value of the codegen flag `flag` in a compiler call.
pub(crate) fn flag_value<'a>(line: &'a str, flag: &str) -> Option<&'a str> {
    let rest = line.split(&format!("-C {flag}=")).nth(1)?;
    rest.split_whitespace().next()
}

pub(crate) fn opt_level(line: &str) -> &str {
    flag_value(line, "opt-level").unwrap_or("0")
}
