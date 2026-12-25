//! `bun check` keeps its state for `fastgate run` and its kin, and a gate checks with none: a pass
//! checked with state never answers a gate, a gate's own full pass answers the next gate, and a
//! gate's failure clears the pass checked with state.

use super::Project;
use crate::common::{commit, document, guard_off, stdout};
use fastgate_base::test_wait::once;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Logs `warm` or `cold` for each check in `.git/bun.calls`, writes its state file when warm, and fails while `.git/fail` is there,
/// which no key holds: so a check with state and one without can disagree on the same inputs.
pub(super) const BUN: &str = r#"
if [ "$1" = "--version" ]; then echo '1.5.0'; exit 0; fi
files() { printf '%s\n' 'bundled:///libs/lib.es5.d.ts' "$PWD/a.ts"; }
case "$*" in *--listFilesOnly*) files; echo '✓ No type errors in 0 files [1ms]' >&2; exit 0 ;; esac
sh ../.git/during 2>/dev/null
prev=''; for word in "$@"; do [ "$prev" = --tsBuildInfoFile ] && state="$word"; prev="$word"; done
case "$*" in *--incremental*) echo warm >> ../.git/bun.calls; : > "$state.bun-check.tsbuildinfo" ;; *) echo cold >> ../.git/bun.calls ;; esac
if [ -e ../.git/fail ]; then
  echo 'a.ts(1,1): error TS2322: wrong type'
  files
  echo 'Found 1 error in 1 file, checked 1 file [1ms]' >&2
  exit 1
fi
files
echo '✓ No type errors in 1 file [1ms]' >&2
"#;

/// The type check of `web/`.
pub(super) const UNIT: &str = "web.typecheck";

const WEB: &str = "language: typescript\nroot: web\npaths: [web/**]\nformat: false\ntest: false\n";

const TOOL: &str = "tools: { typecheck: { name: bun, version: 1.5.0, run: [sh, ./bun] } }\n";

/// Gives the project the one type check [`UNIT`]. `typescript` is the file of the language. A gate
/// asks for a test too, so there is one, of code that no test here edits.
pub(super) fn configure(project: &Project, typescript: &str) {
    project.sample.config(&[
        ("fastgate.yaml", "gate: { without: [lint] }\n"),
        ("languages/typescript.yaml", typescript),
        ("boundaries/web.yaml", WEB),
        (
            "boundaries/src.yaml",
            "paths: [src/**]\ncustom:\n  look: { type: test, run: ['true'], reads: [] }\n",
        ),
    ]);
}

fn project() -> Project {
    let project = Project::new();
    configure(&project, TOOL);
    project.write("web/bun", BUN);
    commit(project.root(), "bun check");
    project.write("web/a.ts", "export const a = 2\n");
    project
}

/// A run whose check has state and leaves a pass, which answers the run after it.
#[track_caller]
fn settled(project: &Project) {
    for ran in [true, false] {
        let before = calls(project).len();
        let (doc, exit) = project.check(UNIT);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(calls(project).len() - before, usize::from(ran), "{doc}");
        assert_eq!(doc["units"][0]["reused"].is_null(), ran, "{doc}");
    }
}

/// Adds a second type check that asks for the same as [`UNIT`], so one run of the tool answers both.
pub(super) fn add_twin(project: &Project) {
    let twin = format!("{WEB}typecheck: {{ also: {{ twin: {{}} }} }}\n");
    project.write(".fastgate/boundaries/web.yaml", &twin);
}

/// The checks Bun made, each `warm` or `cold`.
fn calls(project: &Project) -> Vec<String> {
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    calls.lines().map(str::to_owned).collect()
}

fn gate(project: &Project) -> (String, Option<i32>) {
    let out = project.run(&["gate", "--changed"]);
    (stdout(&out), out.status.code())
}

#[test]
fn a_gate_checks_with_no_state_and_reuses_only_its_own_full_pass() {
    if guard_off() {
        return;
    }
    let project = project();
    settled(&project);
    assert_eq!(calls(&project), ["warm"]);
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        calls(&project),
        ["warm", "cold"],
        "the pass with state never answers a gate: {text}"
    );
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        calls(&project),
        ["warm", "cold"],
        "the gate's own pass answers it: {text}"
    );
    assert!(text.contains("web.typecheck reused from "), "{text}");
}

#[test]
fn a_gate_failure_clears_the_pass_checked_with_state() {
    if guard_off() {
        return;
    }
    let project = project();
    settled(&project);
    project.write(".git/fail", "");
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(1), "{text}");
    assert_eq!(calls(&project), ["warm", "cold"]);
    // A full check found what the state's check passed: that pass is gone, so the next run checks.
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(calls(&project), ["warm", "cold", "warm"], "{doc}");
}

/// The file changed while the gate's check failed over the old text. Both passes were for that text.
#[test]
fn a_gate_failure_before_an_edit_clears_the_pass_checked_with_state() {
    if guard_off() {
        return;
    }
    let project = project();
    settled(&project);
    project.write(".git/fail", "");
    project.write(".git/during", "echo 'export const a = 4' > a.ts\n");
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(3), "{text}");
    fs::remove_file(project.root().join(".git/during")).expect("removed");
    project.write("web/a.ts", "export const a = 2\n");
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(calls(&project), ["warm", "cold", "warm"], "{doc}");
}

/// The lock of the unit's kept state, which its first run with state made.
fn state_lock(project: &Project) -> fs::File {
    fn find(dir: &Path) -> Option<PathBuf> {
        fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                find(&path)
            } else {
                (name.starts_with("bun-check-") && name.ends_with(".lock")).then_some(path)
            }
        })
    }
    let lock = find(project.sample.home.path()).expect("the state's lock");
    fs::File::options()
        .read(true)
        .write(true)
        .open(lock)
        .expect("the lock opens")
}

#[test]
fn a_failure_while_another_run_holds_the_state_clears_the_gates_pass() {
    if guard_off() {
        return;
    }
    let project = project();
    settled(&project);
    // An edit leaves the pass with state behind, so only the gate's pass answers these inputs.
    project.write("web/a.ts", "export const a = 3\n");
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(calls(&project), ["warm", "cold"]);
    // Another run holds the state, so this one checks without it, and fails on the same inputs.
    let held = state_lock(&project);
    held.lock().expect("the state is held");
    project.write(".git/fail", "");
    let mut command = project.sample.kept_command();
    for (name, value) in &project.env {
        command.env(name, value);
    }
    let child = command.args(["typecheck", UNIT, "--json"]);
    let child = child
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("it starts");
    once(|| {
        let calls = calls(&project);
        let missing = format!("the calls of Bun: {calls:?}");
        (calls.len() >= 3).then_some(()).ok_or(missing)
    });
    assert_eq!(
        calls(&project),
        ["warm", "cold", "cold"],
        "a held state gives a check with none"
    );
    // The failed run waits for the holder before it deletes the state.
    held.unlock().expect("the state is let go");
    let (doc, exit) = document(&child.wait_with_output().expect("it ends"));
    assert_eq!(exit, 1, "{doc}");
    // That failure contradicts the gate's pass on the same inputs, so the next gate checks.
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(1), "{text}");
    assert_eq!(calls(&project), ["warm", "cold", "cold", "cold"], "{text}");
}

/// The state files that runs kept and marked as judged, one for each unit with state.
fn kept_states(project: &Project) -> usize {
    fn count(dir: &Path) -> usize {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .map(|entry| match entry.path() {
                path if path.is_dir() => count(&path),
                path => usize::from(
                    path.file_name()
                        .is_some_and(|name| name == "state.bun-check.tsbuildinfo"),
                ),
            })
            .sum()
    }
    count(project.sample.home.path())
}

#[test]
fn a_failure_clears_the_state_of_the_twin_it_answered() {
    if guard_off() {
        return;
    }
    let project = project();
    add_twin(&project);
    commit(project.root(), "a second check");
    project.write("web/a.ts", "export const a = 3\n");
    // A run keeps state only for files older than the current second.
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    for file in ["web/a.ts", "web/bun", "web/tsconfig.json"] {
        let file = fs::File::options()
            .append(true)
            .open(project.root().join(file));
        file.expect("a project file")
            .set_modified(old)
            .expect("its time");
    }
    let (doc, exit) = project.check("web.typecheck-twin");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        kept_states(&project),
        1,
        "the twin's run keeps its state: {doc}"
    );
    project.write(".git/fail", "");
    // One run of Bun answers both units, and its failure contradicts the twin's state too.
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(1), "{text}");
    assert_eq!(calls(&project), ["warm", "cold"], "{text}");
    assert_eq!(kept_states(&project), 0, "{text}");
}

#[test]
fn a_bun_check_stops_on_a_transform_plugin() {
    if guard_off() {
        return;
    }
    let project = project();
    let plugins =
        "{ \"compilerOptions\": { \"plugins\": [{ \"transform\": \"typia/lib/transform\" }] } }\n";
    project.write("web/tsconfig.json", plugins);
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 3, "{doc}");
    assert!(calls(&project).is_empty(), "{doc}");
    assert!(doc.to_string().contains("transform plugin"), "{doc}");
}

#[test]
fn the_report_names_the_bun_that_the_config_names() {
    if guard_off() {
        return;
    }
    let project = project();
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 0, "{doc}");
    let checker = doc["checkers"][UNIT].as_str().unwrap_or_default();
    assert!(
        checker.starts_with("bun-check 1.5.0")
            && checker.contains("web/bun")
            && checker.contains("configured"),
        "{doc:#}"
    );
}
