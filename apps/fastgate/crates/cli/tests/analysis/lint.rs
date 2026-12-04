//! The public changed-only check through Git, the queue and the native report parser.

mod fifo;
mod shadow;
mod sizing;
mod tree;

use crate::common;
use crate::common::{Sample, code, git};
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

fn fixture() -> Sample {
    configure(Sample::new())
}

fn configure(sample: Sample) -> Sample {
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.app-tests]
runner = "command"
command = ["true"]
[[rule]]
paths = ["app/*.py"]
owner = "app-tests"
[target.python]
runner = "ruff"
rung = "lint"
version = "0.17.6"
root = "app"
paths = ["a.py", "b.py"]
launcher = ["sh"]
executable = "./ruff"
reads = ["app/*.py"]
"#,
    )
    .unwrap();
    fs::create_dir(root.join("app")).unwrap();
    fs::write(root.join("app/ruff"), RUFF).unwrap();
    fs::write(root.join("app/a.py"), "original\n").unwrap();
    fs::write(root.join("app/b.py"), "bad\n").unwrap();
    fs::write(root.join("app/ruff.toml"), "").unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\ncalls.log\n",
    )
    .unwrap();
    git(root, &["add", "fastgate.toml", "app"]);
    git(root, &["commit", "-qm", "configure lint"]);
    sample
}

#[test]
fn lint_runs_again_even_with_a_declared_cache_setting() {
    let sample = fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap() + "cache-inputs = \"declared\"\n";
    fs::write(config, text).unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    let run = || {
        let (doc, output) = sample.json(&["lint", "python"]);
        assert_eq!(code(&output), 0, "{doc}");
        assert_eq!(doc["cache"], serde_json::json!([]));
        fs::read_to_string(root.join(".git/calls.log"))
            .unwrap()
            .lines()
            .count()
    };
    let first = run();
    assert!(run() > first);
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
            "echo 'changed during lint' > a.py\ntouch '{}'\nexec sleep 60\nout='[]'",
            ready.display()
        ),
    );
    fs::write(root.join("app/ruff"), slow).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let out = interrupt_when_ready(
        sample.command().args(["lint", "--json"]).envs(fx.env()),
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
    assert_eq!(doc["base_ref"], "HEAD", "{doc}");
    assert_eq!(doc["base"].as_str().unwrap().len(), 40, "{doc}");
    assert!(text.contains("retirement was not proved"), "{text}");
    let (schema, output) = sample.json(&["schema", "lint"]);
    assert_eq!(code(&output), 0);
    assert!(
        jsonschema::validator_for(&schema["schema"])
            .unwrap()
            .is_valid(&doc)
    );
    let scan = fx.store().scan().expect("queue scan");
    let run = scan.leases.first().expect("retained grant").lease.run();
    assert!(fx.assert_retirement_pending(run) > 0);
}

#[test]
fn a_working_tree_change_checks_only_its_file_under_the_lease() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, output) = sample.json(&["lint"]);
    assert_eq!(code(&output), 0, "{doc}");
    assert_eq!(doc["base_ref"], "HEAD");
    assert_eq!(doc["base"].as_str().unwrap().len(), 40);
    assert_eq!(doc["outcome"], "checked", "{doc}");
    assert_eq!(doc["units"][0]["checked"], 1, "{doc}");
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
    let (doc, out) = sample.json(&["lint"]);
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
                !fastgate_process::process::scope::name::is_component(component, 'r')
                    && !component.starts_with("fastgate_tool_"),
                "{scope:?} adds a capture slice beyond {caller:?}"
            );
        }
    }

    fs::write(root.join(".git-fixture-home/detach"), "").unwrap();
    let (doc, out) = sample.json(&["lint"]);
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
    let (clean, output) = sample.json(&["lint"]);
    assert_eq!(code(&output), 0, "{clean}");
    assert_eq!(clean["outcome"], "no-work", "{clean}");
    assert!(!root.join(".git/calls.log").exists());
    let (doc, output) = sample.json(&["lint", "--changed", "HEAD~1"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["base_ref"], "HEAD~1");
    assert_ne!(doc["base"], clean["base"]);
    assert_eq!(doc["units"][0]["findings"][0]["file"], "app/a.py", "{doc}");
    let text = sample.run(&["lint", "--changed", "HEAD~1"]);
    let header = format!(
        "lint changes from HEAD~1 ({})",
        doc["base"].as_str().unwrap()
    );
    assert!(common::stdout(&text).starts_with(&header), "{text:?}");
}

#[test]
fn a_changed_tool_config_reaches_the_entire_unit() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/ruff.toml"), "# changed\n").unwrap();
    let (doc, output) = sample.json(&["lint"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
    assert_eq!(doc["units"][0]["findings"][0]["file"], "app/b.py", "{doc}");
}

#[test]
fn an_unreadable_native_report_is_exit_three_with_its_base() {
    let sample = fixture();
    let root = sample.dir.path();
    let broken = RUFF.replace(r#"printf '%s\n' "$out""#, "echo garbage");
    assert_ne!(broken, RUFF);
    fs::write(root.join("app/ruff"), broken).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (doc, output) = sample.json(&["lint"]);
    assert_eq!(code(&output), 3, "{doc}");
    assert_eq!(doc["base_ref"], "HEAD");
    assert_eq!(doc["units"][0]["status"], "not-run", "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9004", "{doc}");
}

#[test]
fn oxlint_suppression_writers_are_refused_before_any_child() {
    let sample = fixture();
    let root = sample.dir.path();
    let project = root.join("fastgate.toml");
    let config = fs::read_to_string(&project)
        .unwrap()
        .replace("runner = \"ruff\"", "runner = \"oxlint\"")
        .replace("./ruff", "./oxlint")
        .replace("0.17.6", "1.95.0");
    fs::write(
        root.join("app/oxlint"),
        "touch ../.git/calls.log oxlint-suppressions.json",
    )
    .unwrap();
    for flag in ["--suppress-all", "--prune-suppressions"] {
        fs::write(&project, format!("{config}args = [{flag:?}]\n")).unwrap();
        let (doc, out) = sample.json(&["lint"]);
        assert_eq!(code(&out), 2, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG9008", "{doc}");
        assert_eq!(doc["diagnostics"][0]["location"]["file"], "fastgate.toml");
        assert!(!root.join(".git/calls.log").exists());
        assert!(!root.join("app/oxlint-suppressions.json").exists());
    }
}

#[test]
fn a_fallback_checks_full_units_for_unowned_paths_inside_or_outside_the_project() {
    let sample = fixture();
    let root = sample.dir.path();
    let package = root.join("package");
    fs::create_dir(&package).unwrap();
    for name in ["app", "fastgate.toml"] {
        fs::rename(root.join(name), package.join(name)).unwrap();
    }
    let outside = root.join("shared.txt");
    let inside = package.join("README.md");
    for file in [&outside, &inside] {
        fs::write(file, "before\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "lint a package inside a repository"],
    );
    for (file, args, source) in [
        (outside, &["lint", "--json", "python"][..], "original\n"),
        (inside, &["lint", "--json"][..], "changed\n"),
    ] {
        fs::write(&file, "changed\n").unwrap();
        fs::write(package.join("app/a.py"), source).unwrap();
        let output = sample.run_in(&package, args, &[]);
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(code(&output), 1, "{file:?}: {doc}");
        assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
        assert_eq!(doc["units"][0]["findings"][0]["file"], "app/b.py", "{doc}");
        fs::write(file, "before\n").unwrap();
    }
}

#[test]
fn coverage_only_suppresses_a_fallback_with_an_equivalent_full_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let project = root.join("fastgate.toml");
    let config = fs::read_to_string(&project).unwrap();
    let (_, operands) = config.split_once("[target.python]\n").unwrap();
    let project_config = format!("{config}covered-by = [\"cover\"]\n");
    let configure = |cover: &str| {
        fs::write(
            &project,
            format!("{project_config}\n[target.cover]\nselection = \"affected\"\n{cover}"),
        )
        .unwrap();
    };
    configure(operands);
    let native = RUFF.replace(
        r#"case "$*" in *--show-files*) printf '%s\n' a.py b.py; exit 0 ;; esac"#,
        r#"case "$*" in *--show-files*)
for f in "$@"; do case "$f" in a.py|b.py) printf '%s\n' "$f" ;; esac; done
exit 0 ;; esac"#,
    );
    assert_ne!(native, RUFF);
    fs::write(root.join("app/ruff"), native).unwrap();
    let readme = root.join("README.md");
    fs::write(&readme, "old\n").unwrap();
    git(root, &["add", "fastgate.toml", "app/ruff", "README.md"]);
    git(
        root,
        &["commit", "-qm", "declare an affected covering lint unit"],
    );
    fs::write(readme, "unowned change\n").unwrap();
    fs::write(root.join("app/a.py"), "clean owned change\n").unwrap();

    assert_covered_fallback(&sample, &[("cover", 1), ("python", 2)]);
    fs::write(root.join("app/ruff.toml"), "# widen both units\n").unwrap();
    assert_covered_fallback(&sample, &[("cover", 2)]);
    configure(&operands.replace("paths = [\"a.py\", \"b.py\"]", "paths = [\"a.py\"]"));
    assert_covered_fallback(&sample, &[("cover", 1), ("python", 2)]);
}

fn assert_covered_fallback(sample: &Sample, expected: &[(&str, u64)]) {
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 1, "{doc}");
    let units = doc["units"].as_array().unwrap();
    let checks: Vec<_> = units
        .iter()
        .map(|unit| {
            (
                unit["name"].as_str().unwrap(),
                unit["checked"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(checks, expected, "{doc}");
    assert!(
        units
            .iter()
            .flat_map(|unit| unit["findings"].as_array().unwrap())
            .any(|finding| finding["file"] == "app/b.py"),
        "{doc}"
    );
}

#[test]
fn an_ignored_tracked_symlink_change_checks_an_affected_unit_in_full() {
    use std::os::unix::fs::symlink;

    let sample = fixture();
    let root = sample.dir.path();
    let project = root.join("fastgate.toml");
    let config = fs::read_to_string(&project).unwrap().replace(
        "rung = \"lint\"",
        "rung = \"lint\"\nselection = \"affected\"",
    );
    fs::write(
        &project,
        format!("{config}\n[[rule]]\npaths = [\"pivot\"]\nignore = true\n"),
    )
    .unwrap();
    let link = root.join("pivot");
    symlink("app/a.py", &link).unwrap();
    git(root, &["add", "fastgate.toml", "pivot"]);
    git(
        root,
        &["commit", "-qm", "track an otherwise ignored symlink"],
    );
    fs::remove_file(&link).unwrap();
    symlink("app/b.py", &link).unwrap();
    let (doc, output) = sample.json(&["lint"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
    assert_eq!(doc["units"][0]["findings"][0]["file"], "app/b.py", "{doc}");
}

#[test]
fn clearing_or_deleting_either_kind_of_fragment_checks_the_new_scope() {
    for (fragment, content, empty) in [
        (
            "fastgate.extra.json",
            r#"{"target":{"python":{"paths":["a*.py"]}}}"#,
            "{}",
        ),
        (
            "parts/native.toml",
            "[target.python]\npaths = [\"a*.py\"]\n",
            "",
        ),
    ] {
        for remove in [false, true] {
            let sample = fixture();
            let root = sample.dir.path();
            let path = root.join(fragment);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            let project = root.join("fastgate.toml");
            let body = fs::read_to_string(&project)
                .unwrap()
                .replace("paths = [\"a.py\", \"b.py\"]\n", "");
            fs::write(
                &project,
                format!(
                    "[project]\ninclude = [\"parts/*.toml\"]\n{body}\n[[rule]]\npaths = [{fragment:?}]\nignore = true\n"
                ),
            )
            .unwrap();
            git(root, &["add", "-A"]);
            git(
                root,
                &["commit", "-qm", "configure one file through a fragment"],
            );
            let (before, out) = sample.json(&["lint", "--changed", "HEAD~1"]);
            assert_eq!(code(&out), 0, "{fragment}: {before}");
            assert_eq!(before["units"][0]["checked"], 1, "{fragment}: {before}");
            if remove {
                fs::remove_file(&path).unwrap();
            } else {
                fs::write(&path, empty).unwrap();
            }
            let (doc, out) = sample.json(&["lint"]);
            assert_eq!(code(&out), 1, "{fragment}, remove={remove}: {doc}");
            assert_eq!(doc["units"][0]["findings"][0]["file"], "app/b.py", "{doc}");
        }
    }
}

fn oxlint_fixture() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.javascript]
runner = "oxlint"
rung = "lint"
version = "1.95.0"
root = "app"
paths = ["src"]
launcher = ["sh"]
executable = "./oxlint"
reads = ["app/src/**"]
[[rule]]
paths = ["app/.eslintignore", "app/.gitignore", "app/oxlint-suppressions.json", "app/src/.customignore"]
ignore = true
"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(root.join("app/src/a.ts"), "const good = 1;\n").unwrap();
    fs::write(root.join("app/src/b.ts"), "debugger;\n").unwrap();
    fs::write(
        root.join("app/oxlint"),
        r#"
if [ "$1" = --version ]; then echo 'Version: 1.95.0'; exit 0; fi
if [ "$1" = --print-config ]; then echo '{"rules":{}}'; exit 0; fi
case "$*" in
  *--debug=files*)
    echo src/a.ts
    if ! grep -qs b.ts .eslintignore .gitignore src/.customignore; then echo src/b.ts; fi
    exit 0 ;;
esac
case "$*" in
  *src/b.ts*)
    if ! grep -qs b.ts oxlint-suppressions.json; then
      echo '{"diagnostics":[{"message":"unexpected debugger","code":"eslint(no-debugger)","severity":"error","filename":"src/b.ts"}],"number_of_files":2}'
      exit 1
    fi
    echo '{"diagnostics":[],"number_of_files":2}' ;;
  *) echo '{"diagnostics":[],"number_of_files":1}' ;;
esac
"#,
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "configure native Oxlint"]);
    sample
}

#[test]
fn removing_an_oxlint_ignore_or_suppression_checks_unchanged_sources() {
    for (name, entry) in [
        (".eslintignore", "src/b.ts\n"),
        (".gitignore", "src/b.ts\n"),
        (
            "oxlint-suppressions.json",
            r#"{"src/b.ts":{"eslint(no-debugger)":{"count":1}}}"#,
        ),
    ] {
        let sample = oxlint_fixture();
        let root = sample.dir.path();
        let input = format!("app/{name}");
        fs::write(root.join(&input), entry).unwrap();
        git(root, &["add", &input]);
        git(root, &["commit", "-qm", "hide the tracked finding"]);
        fs::remove_file(root.join(input)).unwrap();
        let (doc, out) = sample.json(&["lint"]);
        assert_eq!(code(&out), 1, "{name}: {doc}");
        assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
        assert_eq!(
            doc["units"][0]["findings"][0]["file"], "app/src/b.ts",
            "{doc}"
        );
    }
}

#[test]
fn removing_an_oxlint_custom_ignore_in_a_child_directory_checks_unchanged_sources() {
    let sample = oxlint_fixture();
    let root = sample.dir.path();
    let project = root.join("fastgate.toml");
    let config = fs::read_to_string(&project).unwrap().replace(
        "reads = [\"app/src/**\"]",
        "reads = [\"app/src/**\"]\nargs = [\"--ignore-path=.customignore\"]",
    );
    fs::write(&project, config).unwrap();
    let ignore = "app/src/.customignore";
    fs::write(root.join(ignore), "b.ts\n").unwrap();
    git(root, &["add", "fastgate.toml", ignore]);
    git(
        root,
        &["commit", "-qm", "ignore a source from its own directory"],
    );

    let (before, out) = sample.json(&["lint", "--changed", "HEAD~1"]);
    assert_eq!(code(&out), 0, "{before}");
    assert_eq!(before["units"][0]["checked"], 1, "{before}");
    fs::remove_file(root.join(ignore)).unwrap();
    let (after, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 1, "{after}");
    assert_eq!(after["units"][0]["checked"], 2, "{after}");
    assert_eq!(
        after["units"][0]["findings"][0]["file"], "app/src/b.ts",
        "{after}"
    );
}

#[test]
fn an_edit_between_worker_selection_and_capture_setup_refuses_the_report() {
    use std::os::unix::fs::PermissionsExt;

    if common::guard_off() {
        return; // This fixture intercepts the user manager's capture-slice setup.
    }
    for raced in ["a.py", "b.py"] {
        let sample = fixture();
        let root = sample.dir.path();
        let helpers = root.join(".git-fixture-home/bin");
        let busctl = helpers.join("busctl");
        fs::create_dir_all(&helpers).unwrap();
        fs::write(
            &busctl,
            r#"#!/bin/sh
set -eu
case "$*" in
  *StartTransientUnit*"fast-gate runner "*\ tool_*)
    printf 'changed during capture setup\n' > "$FG_LINT_RACE_FILE"
    ;;
esac
exec /usr/bin/busctl "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(busctl, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("app/a.py"), "edited\n").unwrap();
        // A project configuration edit exercises the separately scoped capture path.
        let config = root.join("fastgate.toml");
        let source_config = fs::read_to_string(&config).unwrap();
        fs::write(config, format!("{source_config}\n")).unwrap();
        let path = format!("{}:{}", helpers.display(), std::env::var("PATH").unwrap());
        let source = root.join("app").join(raced);
        let output = sample.run_env(
            &["lint", "--json"],
            &[
                ("PATH", &path),
                ("FG_LINT_RACE_FILE", source.to_str().unwrap()),
            ],
        );
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            fs::read_to_string(source).unwrap(),
            "changed during capture setup\n",
            "the fixture reached capture setup"
        );
        assert_eq!(code(&output), 3, "{raced}: {doc}");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "FG9013"),
            "{doc}"
        );
    }
}

#[test]
fn a_later_unit_cannot_invalidate_an_earlier_native_only_input() {
    let sample = fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let units = fs::read_to_string(&config)
        .unwrap()
        .replace("paths = [\"a.py\", \"b.py\"]", "paths = [\"*.py\"]");
    fs::write(
        &config,
        format!(
            r#"
[share]
cpu = "1"
{units}
[target.second]
runner = "ruff"
rung = "lint"
version = "0.17.6"
root = "side"
paths = ["a.py"]
launcher = ["sh"]
executable = "./ruff"
reads = ["side/*.py"]
"#
        ),
    )
    .unwrap();
    git(root, &["rm", "--cached", "-q", "app/b.py"]);
    fs::write(
        root.join(".gitignore"),
        ".git-fixture-home/\napp/b.py\nchecked-first\n",
    )
    .unwrap();
    fs::write(root.join("app/b.py"), "clean native-only input\n").unwrap();
    let marker = RUFF.replace(
        "printf '%s\\n' \"$out\"",
        "test \"$files\" = 2 && touch ../.git/checked-first\nprintf '%s\\n' \"$out\"",
    );
    fs::write(root.join("app/ruff"), marker).unwrap();
    fs::create_dir(root.join("side")).unwrap();
    fs::write(root.join("side/a.py"), "clean\n").unwrap();
    fs::write(root.join("side/ruff.toml"), "").unwrap();
    let second = RUFF
        .replace("a.py b.py; exit 0", "a.py; exit 0")
        .replace("echo 'ruff 0.17.6'", "test -f ../.git/checked-first || exit 4; printf 'late edit\\n' > ../app/b.py; echo 'ruff 0.17.6'");
    fs::write(root.join("side/ruff"), second).unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "run the native units in a single lane"],
    );
    for dir in ["app", "side"] {
        fs::write(root.join(dir).join("ruff.toml"), "# check the full unit\n").unwrap();
    }

    let (doc, out) = sample.json(&["lint"]);
    assert!(root.join(".git/checked-first").is_file(), "{doc}");
    assert_eq!(
        fs::read_to_string(root.join("app/b.py")).unwrap(),
        "late edit\n"
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9013"),
        "{doc}"
    );
}

#[test]
fn a_live_version_probe_detects_a_changed_payload_behind_the_same_elf() {
    let sample = fixture();
    let root = sample.dir.path();
    let support = root.join(".git-fixture-home");
    fs::create_dir(&support).unwrap();
    let source = support.join("shim.c");
    fs::write(
        &source,
        r#"#include <unistd.h>
int main(int argc, char **argv) {
    (void)argc;
    execv("../.git-fixture-home/payload", argv);
    return 127;
}
"#,
    )
    .unwrap();
    assert!(
        std::process::Command::new("cc")
            .arg(source)
            .arg("-o")
            .arg(root.join("app/ruff"))
            .status()
            .unwrap()
            .success()
    );
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config)
        .unwrap()
        .replace("launcher = [\"sh\"]\n", "");
    fs::write(config, text).unwrap();
    git(root, &["add", "app/ruff", "fastgate.toml"]);
    git(root, &["commit", "-qm", "configure a native proxy"]);
    let payload = support.join("payload");
    executable(&payload, &format!("#!/bin/sh\n{RUFF}"));
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (green, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 0, "{green}");
    executable(
        &payload,
        &format!("#!/bin/sh\n{}", RUFF.replace("0.17.6", "0.17.5")),
    );
    let (red, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{red}");
    assert!(red.to_string().contains("FG9003"), "{red}");
}

#[test]
fn the_launcher_cannot_change_between_its_version_probe_and_first_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let launcher = outside.path().join("launcher");
    let replacement = outside.path().join("replacement");
    executable(
        &replacement,
        "#!/bin/sh\nprintf 'new launcher used' > ../.git/calls.log\nexec sh \"$@\"\n",
    );
    executable(
        &launcher,
        &format!(
            r#"#!/bin/sh
if [ "$2" = --version ]; then
    sh "$@"
    mv '{}' "$0"
    exit 0
fi
exec sh "$@"
"#,
            replacement.display()
        ),
    );
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "launcher = [\"sh\"]",
        &format!("launcher = [{:?}]", launcher.to_str().unwrap()),
    );
    fs::write(config, text).unwrap();
    git(root, &["add", "fastgate.toml"]);
    git(root, &["commit", "-qm", "configure an external launcher"]);
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (report, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{report}");
    assert!(report.to_string().contains("FG9013"), "{report}");
    let calls = fs::read_to_string(root.join(".git/calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.ends_with(" --version\n"), "{calls}");
}

fn executable(path: &std::path::Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_linked_package_payload_is_bound_even_when_realpath_leaves_node_modules() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let package = outside.path();
    let payload = package.join("payload");
    fs::write(
        package.join("package.json"),
        r#"{"name":"fixture-tool","bin":{"ruff":"./ruff"}}"#,
    )
    .unwrap();
    fs::write(&payload, "original\n").unwrap();
    let native = RUFF.replace(
        "echo 'ruff 0.17.6'",
        &format!("echo changed > '{}'; echo 'ruff 0.17.6'", payload.display()),
    );
    fs::write(package.join("ruff"), native).unwrap();
    let installed = root.join("app/node_modules/.bin");
    fs::create_dir_all(&installed).unwrap();
    std::os::unix::fs::symlink(package.join("ruff"), installed.join("ruff")).unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\nnode_modules/\n",
    )
    .unwrap();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config)
        .unwrap()
        .replace("./ruff", "./node_modules/.bin/ruff");
    fs::write(config, text).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();

    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert_eq!(fs::read_to_string(payload).unwrap(), "changed\n");
}

#[test]
fn a_replaced_launcher_ancestor_invalidates_the_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for (dir, text) in [
        ("active/launcher", "old"),
        ("alternate/launcher", "changed"),
    ] {
        fs::create_dir_all(home.join(dir)).unwrap();
        fs::write(home.join(dir).join("policy"), text).unwrap();
    }
    let launcher = home.join("active/launcher/run");
    executable(
        &launcher,
        &format!(
            r#"#!/bin/sh
case " $* " in
  *" --show-files "*)
    mv '{home}/active' '{home}/retired'
    mv '{home}/alternate' '{home}/active'
    grep -q changed '{home}/active/launcher/policy' || exit 9
    touch ../.git/launcher.used
    ;;
esac
exec sh "$@"
"#,
            home = home.display(),
        ),
    );
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "launcher = [\"sh\"]",
        &format!("launcher = [{:?}]", launcher.to_str().unwrap()),
    );
    fs::write(config, text).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();

    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/launcher.used").exists());
    assert_eq!(
        fs::read_to_string(home.join("active/launcher/policy")).unwrap(),
        "changed"
    );
}

#[test]
fn a_stably_unreadable_scan_leaf_preserves_the_lint_verdict() {
    use std::os::unix::fs::PermissionsExt;

    for linked in [false, true] {
        let sample = fixture();
        let root = sample.dir.path();
        let outside = tempfile::tempdir().unwrap();
        let input = root.join("unreadable.txt");
        let target = if linked {
            let file = outside.path().join("target.txt");
            std::os::unix::fs::symlink(&file, &input).unwrap();
            file
        } else {
            input
        };
        fs::write(&target, "a fixture input\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
        fs::write(root.join("app/a.py"), "edited\n").unwrap();
        let (doc, out) = sample.json(&["lint", "python"]);
        assert_eq!(code(&out), 1, "{doc}");
        assert_eq!(doc["units"][0]["status"], "failed", "{doc}");
        assert!(
            doc.to_string().contains("scan refused: permission denied"),
            "{doc}"
        );
        assert!(doc.to_string().contains(target.to_str().unwrap()), "{doc}");
    }
}
