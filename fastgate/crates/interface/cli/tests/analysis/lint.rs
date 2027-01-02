//! The public changed-only check through Git, the queue and the native report parser.

mod edits;
mod fifo;
#[cfg(target_os = "linux")]
mod leftover;
mod oxlint;
mod passes;
mod room;
mod scan_window;
mod scope;
mod sizing;
mod start;
mod twice;

use crate::common;
use crate::common::kinds::since;
use crate::common::{Sample, code, commit, git, write};
use std::fs;

const RUFF: &str = r#"
if [ -d ../.git ]; then printf '%s %s\n' "$FASTGATE_LEASE" "$*" >> ../.git/calls.log; fi
case "$1" in --version) echo 'ruff 0.17.6'; exit 0 ;; esac
case "$*" in *--show-files*) printf '%s\n' a.py b.py; exit 0 ;; esac
out='[]'
files=0
exit_code=0
for file in "$@"; do
    case "$file" in
        a.py|./a.py|b.py|./b.py)
            files=$((files + 1))
            printf '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: %s\n' "$file" >&2
            if grep -q bad "$file"; then
                out=$(printf '[{"code":"F401","filename":"%s","location":{"row":1,"column":1},"message":"bad","fix":null}]' "$file")
                exit_code=1
            fi
            ;;
    esac
done
printf '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked %s files in: 1ms\n' "$files" >&2
printf '%s\n' "$out"
exit "$exit_code"
"#;

/// The boundary of the two Python files, and the start of the stand-in for its lint.
const PYTHON: &str = ".fastgate/boundaries/python.yaml";
const LINTED: &str = "language: python\nroot: app\npaths: [app/a.py, app/b.py]\ntypecheck: false\n";
const RUN: &str = "sh, ./ruff";

/// The file of the language, whose Ruff starts with the words `run`.
fn ruff_run_by(run: &str) -> String {
    format!("tools: {{ lint: {{ name: ruff, version: 0.17.6, run: [{run}] }} }}\n")
}

/// Starts the sample's Ruff with other words.
fn starts_with(sample: &Sample, run: &str) {
    sample.write(".fastgate/languages/python.yaml", &ruff_run_by(run));
}

/// The boundary `python` with the lint `python.lint`, which passes `a.py` and finds a fault in
/// `b.py`.
fn fixture() -> Sample {
    let sample = Sample::with_config(&[
        ("languages/python.yaml", &ruff_run_by(RUN)),
        ("boundaries/python.yaml", LINTED),
    ]);
    let root = sample.dir.path();
    write(root, "app/ruff", RUFF);
    write(root, "app/a.py", "original\n");
    write(root, "app/b.py", "bad\n");
    fs::write(root.join("app/ruff.toml"), "").unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\ncalls.log\n",
    )
    .unwrap();
    commit(root, "configure lint");
    sample
}

#[test]
fn a_foreground_interrupt_preserves_lints_retirement_refusal_and_exits_130() {
    use common::interrupt::{RefusedStop, interrupt_when_ready};

    if common::guard_off() {
        return;
    }
    let fx = RefusedStop::new(fixture());
    let sample = &fx.sample;
    let root = sample.dir.path();
    let ready = sample.home.path().join("lint-ready");
    let slow = RUFF.replace(
        "out='[]'",
        &format!(
            "echo 'changed during lint' > a.py\ntouch '{}'\nexec sleep 600\nout='[]'",
            ready.display()
        ),
    );
    fs::write(root.join("app/ruff"), slow).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let out = interrupt_when_ready(
        sample
            .command()
            .args(["run", "--only", "lint", "--delta", "HEAD", "--json"])
            .envs(fx.env()),
        &ready,
    );

    let text = common::stdout(&out);
    assert_eq!(
        fs::read_to_string(root.join("app/a.py")).unwrap(),
        "changed during lint\n"
    );
    assert_eq!(code(&out), 130, "{text}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert_eq!(doc["ok"], false, "{doc}");
    assert!(since(&doc, "HEAD"), "{doc}");
    assert_eq!(doc["base"].as_str().unwrap().len(), 40, "{doc}");
    assert!(text.contains("retirement was not proved"), "{text}");
    common::conforms(sample, &["run"], &doc);
    let scan = fx.store().scan().expect("queue scan");
    let run = scan.leases.first().expect("retained grant").lease.run();
    assert!(fx.assert_retirement_pending(run) > 0);
}

#[test]
fn agent_output_keeps_the_lint_verdict_and_json_wins() {
    let sample = fixture();
    sample.write("app/a.py", "edited\n");
    let args = ["run", "--only", "lint", "--delta", "HEAD", "--agent"];
    let out = sample.run(&args);
    let text = common::stdout(&out);
    assert_eq!(code(&out), 0, "{out:?}");
    assert!(text.contains("fastgate run: green · 1 check"), "{text}");
    assert!(!text.contains("✓ python.lint"), "{text}");
    let (doc, out) = sample.json(&args);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["verdict"]["targets"]["passed"], 1, "{doc}");
}

#[test]
fn a_working_tree_change_checks_only_its_file_under_the_lease() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 0, "{doc}");
    assert!(since(&doc, "HEAD"), "{doc}");
    assert_eq!(doc["base"].as_str().unwrap().len(), 40);
    assert_eq!(doc["targets"][0]["checked"], 1, "{doc}");
    let lease = doc["lease"].as_str().unwrap();
    let calls = fs::read_to_string(root.join(".git/calls.log")).unwrap();
    assert!(
        calls
            .lines()
            .all(|line| line.starts_with(&format!("{lease} "))),
        "{calls}"
    );
    let check = calls.lines().last().unwrap();
    assert!(check.contains("a.py") && !check.contains("b.py"), "{calls}");
}

fn fixture_cgroup(text: &str) -> &std::path::Path {
    std::path::Path::new(
        text.lines()
            .find_map(|line| line.strip_prefix("0::"))
            .unwrap(),
    )
}

#[test]
fn a_one_file_capture_uses_the_lease_and_retires_a_detached_child() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::create_dir(root.join(".git-fixture-home")).unwrap();
    let record_scope = r#"
cat /proc/self/cgroup > ../.git/cgroup
if [ -e ../.git-fixture-home/detach ]; then
    setsid sh -c 'echo "$$" > ../.git/helper; exec sleep 30' </dev/null >/dev/null 2>&1 &
    while [ ! -s ../.git/helper ]; do sleep 0.01; done
fi
"#;
    fs::write(root.join("app/ruff"), format!("{record_scope}{RUFF}")).unwrap();
    git(root, &["add", "app/ruff"]);
    git(root, &["commit", "-qm", "configure the fixture tool"]);
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc}");
    let scope = fs::read_to_string(root.join(".git/cgroup")).unwrap();
    let scope = fixture_cgroup(&scope);
    let caller = fs::read_to_string("/proc/self/cgroup").unwrap();
    let caller = fixture_cgroup(&caller);
    // The caller's scope and new lease can be siblings under the caller's deepest slice.
    let added = scope
        .components()
        .zip(caller.components())
        .take_while(|(actual, outer)| actual == outer)
        .count();
    for entry in scope.components().skip(added) {
        let name = entry.as_os_str().to_str().unwrap();
        if let Some(stem) = name.strip_suffix(".slice") {
            let component = stem.rsplit('-').next().unwrap();
            assert!(
                !fastgate_exec::isolation::systemd::scope::name::is_component(component, 'r')
                    && !component.starts_with("fastgate_tool_"),
                "{scope:?} adds a capture slice beyond {caller:?}"
            );
        }
    }

    fs::write(root.join(".git-fixture-home/detach"), "").unwrap();
    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc}");
    let pid = fs::read_to_string(root.join(".git/helper")).unwrap();
    assert!(!std::path::Path::new("/proc").join(pid.trim()).exists());
}

#[test]
fn a_committed_change_uses_the_requested_base_and_returns_its_findings() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/a.py"), "bad\n").unwrap();
    git(root, &["commit", "-qam", "change to lint"]);
    let (clean, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 0, "{clean}");
    assert_eq!(clean["verdict"]["state"], "no_work", "{clean}");
    assert!(!root.join(".git/calls.log").exists());
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD~1"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert!(since(&doc, "HEAD~1"), "{doc}");
    assert_ne!(doc["base"], clean["base"]);
    assert_eq!(
        doc["targets"][0]["findings"][0]["file"], "app/a.py",
        "{doc}"
    );
    let text = sample.run(&["run", "--only", "lint", "--delta", "HEAD~1"]);
    let text = common::stdout(&text);
    assert!(text.starts_with("fastgate run: lint · "), "{text}");
    let last = text.lines().last().expect("a last line");
    assert!(
        last.ends_with("the changes since HEAD~1 do not reach"),
        "{text}"
    );
}

#[test]
fn an_unreadable_native_report_is_exit_three_with_its_base() {
    let sample = fixture();
    let root = sample.dir.path();
    let broken = RUFF.replace(r#"printf '%s\n' "$out""#, "echo garbage");
    assert_ne!(broken, RUFF);
    fs::write(root.join("app/ruff"), broken).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 3, "{doc}");
    assert!(since(&doc, "HEAD"), "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9004", "{doc}");
}

/// The file lies behind a link out of the checkout, so no line of `.fastignore` is named.
#[test]
fn a_stably_unreadable_file_behind_a_link_gives_the_lint_no_verdict() {
    use std::os::unix::fs::PermissionsExt;

    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("target.txt");
    std::os::unix::fs::symlink(&target, root.join("unreadable.txt")).unwrap();
    fs::write(&target, "a fixture input\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, out) = sample.json(&["run", "python.lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    let cause = doc["diagnostics"][0]["cause"].as_str().unwrap();
    for part in [
        "scan refused: permission denied",
        "Give the user that runs fastgate read access",
        target.to_str().unwrap(),
    ] {
        assert!(cause.contains(part), "{part}: {doc}");
    }
    assert!(!cause.contains(".fastignore"), "{doc}");
}
