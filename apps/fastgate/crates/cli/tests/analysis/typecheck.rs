//! Whole-unit typechecks through Git selection, the queue worker and native evidence.

mod ty;
mod width;

use crate::common::{Sample, code, git, stdout};
use serde_json::Value;
use std::{fs, path::Path};

const MYPY: &str = r#"
test "$PYTHONDONTWRITEBYTECODE" = 1 || exit 9
printf '%s %s\n' "$FASTGATE_LEASE" "$*" >> ../.git/python.calls
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
case "$*" in *--no-incremental*--cache-dir=/dev/null*) ;; *) exit 9 ;; esac
if grep -q unverified pkg/a.py; then exit 0; fi
source() {
  printf "LOG:  Found source: BuildSource(path='pkg/%s.py', module='%s', has_text=False, base_dir='pkg', followed=False)\n" "$1" "$1" >&2
}
source a
case "$*" in *' pkg/a.py')
  echo 'LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors' >&2
  exit 0 ;;
esac
source b
if grep -q broken pkg/a.py; then
  echo '{"file":"pkg/b.py","line":1,"column":0,"message":"imported value has the wrong type","code":"assignment","severity":"error"}'
  echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 1 errors' >&2
  exit 1
fi
echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors' >&2
"#;

const TSC: &str = r#"
printf '%s %s\n' "$FASTGATE_LEASE" "$*" >> ../.git/web.calls
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *--noEmit*--incremental\ false*--checkers*) ;; *) exit 9 ;; esac
case "$*" in *--listFilesOnly*) printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"; exit 0 ;; esac
if grep -q drift a.ts; then printf '// changed during check\n' >> b.ts; fi
if grep -q broken a.ts; then
  echo 'b.ts(1,1): error TS2322: imported value has the wrong type'
  printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"
  exit 1
fi
printf '%s\n' "$PWD/a.ts" "$PWD/b.ts"
"#;

const PYTHON: &str = r#"rung = "typecheck"
runner = "mypy"
root = "app"
paths = ["pkg"]
launcher = ["sh"]
executable = "./mypy"
version = "2.4.1"
reads = ["app/pkg/*.py", "shared/*.py"]
"#;

const WEB: &str = r#"rung = "typecheck"
runner = "tsc"
root = "web"
launcher = ["sh"]
executable = "./tsc"
version = "7.0.2"
project-file = "tsconfig.json"
follows = ["web-tests"]
"#;

fn fixture() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    for directory in ["app/pkg", "web", "shared"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    let config = format!(
        r#"[target.web-tests]
runner = "command"
command = ["true"]
owns = ["web/*.ts"]
[target.python-types]
{PYTHON}
[target.web-types]
{WEB}
[target.manual-types]
selection = "opt-in"
{WEB}
[target.python-lint]
rung = "lint"
runner = "ruff"
root = "app"
version = "0.17.6"
executable = "./ruff"
reads = ["app/pkg/*.py"]
[[rule]]
paths = ["app/pkg/*.py", "shared/*.py", "web/*.json"]
ignore = true
"#,
    );
    for (file, content) in [
        ("fastgate.toml", config.as_str()),
        ("app/mypy", MYPY),
        ("app/pkg/a.py", "value = 1\n"),
        ("app/pkg/b.py", "from a import value\n"),
        ("web/tsc", TSC),
        ("web/a.ts", "export const value = 1;\n"),
        ("web/b.ts", "import { value } from './a';\n"),
        ("web/tsconfig.json", r#"{"extends":"./tsconfig.base.json"}"#),
        ("web/tsconfig.base.json", "{}"),
        ("shared/shapes.py", "value = 1\n"),
        (".git/info/exclude", ".fastgate-settings/\n*.calls\n"),
    ] {
        fs::write(root.join(file), content).unwrap();
    }
    git(root, &["add", "fastgate.toml", "app", "web", "shared"]);
    git(root, &["commit", "-qm", "configure native typechecks"]);
    sample
}

fn units(doc: &Value) -> Vec<&str> {
    doc["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| unit["name"].as_str().unwrap())
        .collect()
}

#[test]
fn four_typechecks_have_room_under_a_four_gib_parent_that_uses_memory() {
    if crate::common::guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("web/a.ts"), "export const value = 2;\n").unwrap();
    fs::write(root.join("drive.py"), r#"
import subprocess
import sys
from pathlib import Path

held = bytearray(96 * 1024 * 1024)
for offset in range(0, len(held), 4096):
    held[offset] = 1
children = []
for index in range(4):
    with (Path(sys.argv[2]) / f"child-{index}.json").open("w") as out:
        children.append(subprocess.Popen([sys.argv[1], "typecheck", "web-types", "--json"], stdout=out))
statuses = [child.wait() for child in children]
if any(statuses) or not held[0]:
    raise SystemExit(1)
"#).unwrap();
    let config = root.join("fastgate.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    let receipts = serde_json::to_string(sample.home.path()).unwrap();
    // The resident allocation can make a child wait for memory. Leave room in
    // the deadline for all four verified completions under suite load.
    text.push_str(&format!(
        r#"
[share]
memory = "4GiB"
cpu = "4"

[external.serial]
root = "outside"
targets = ["outer"]

[target.outer]
runner = "command"
command = ["python3", "drive.py", {bin}, {receipts}]
timeout = "60s"
"#
    ));
    fs::write(config, text).unwrap();
    let (doc, out) = sample.json_env(&["run", "outer"], &[("FG_TEST_COLD_MEMORY_MIB", "4096")]);
    let children = (0..4)
        .map(|n| {
            fs::read_to_string(sample.home.path().join(format!("child-{n}.json")))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();
    assert_eq!(code(&out), 0, "{doc}\n{children:?}");
    for result in children {
        let child: Value = serde_json::from_str(&result).expect("each caller reported");
        assert_eq!(units(&child), vec!["web-types"], "{child}");
        let bytes = child["memory_bytes"]
            .as_u64()
            .expect("a verified child allocation");
        assert!(bytes > 0 && bytes <= 1 << 30, "{child}");
    }
}

#[test]
fn a_committed_python_change_checks_the_unchanged_consumer_under_one_lease() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/pkg/a.py"), "value = 'broken'\n").unwrap();
    git(
        root,
        &["commit", "-qam", "change the type of an imported value"],
    );

    let (clean, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert_eq!(clean["base_ref"], "HEAD");
    assert_eq!(clean["outcome"], "no-work");
    assert!(!root.join(".git/python.calls").exists());

    let (doc, out) = sample.json(&["typecheck", "--changed", "HEAD~1"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["command"], "typecheck");
    assert_eq!(doc["base_ref"], "HEAD~1");
    assert_ne!(doc["base"], clean["base"]);
    assert_eq!(units(&doc), ["python-types"], "{doc}");
    assert_eq!(doc["units"][0]["checked"], 2);
    assert_eq!(doc["units"][0]["findings"][0]["file"], "app/pkg/b.py");
    assert_python_lease(root, &doc);
    assert!(!root.join(".git/web.calls").exists());

    let out = sample.run(&["typecheck", "--changed", "HEAD~1"]);
    let header = format!(
        "typecheck changes from HEAD~1 ({})",
        doc["base"].as_str().unwrap()
    );
    assert!(stdout(&out).starts_with(&header));
}

fn assert_python_lease(root: &Path, doc: &Value) {
    let calls = fs::read_to_string(root.join(".git/python.calls")).unwrap();
    let prefix = format!("{} ", doc["lease"].as_str().unwrap());
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls.lines().all(|line| line.starts_with(&prefix)),
        "{calls}"
    );
}

#[test]
fn tsc_follows_an_owner_and_checks_the_full_project_with_the_lease_share() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("web/a.ts"), "export const value = 'broken';\n").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(units(&doc), ["web-types"], "{doc}");
    assert_eq!(doc["units"][0]["checked"], 2);
    assert_eq!(doc["units"][0]["findings"][0]["file"], "web/b.ts");
    let calls = fs::read_to_string(root.join(".git/web.calls")).unwrap();
    let checkers = format!("--checkers {}", doc["threads"].as_u64().unwrap());
    assert_eq!(calls.lines().count(), 4, "{calls}");
    assert!(calls.contains("--showConfig"), "{calls}");
    assert!(calls.contains(&checkers), "{calls}");
    assert!(calls.contains("--listFilesOnly"), "{calls}");
    assert!(calls.contains("web/tsconfig.json"), "{calls}");
    assert!(!root.join(".git/python.calls").exists());
}

#[test]
fn opt_in_is_explicit_and_a_name_never_selects_a_different_rung() {
    let sample = fixture();
    let (clean, out) = sample.json(&["typecheck", "manual-types"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert_eq!(clean["outcome"], "no-work");
    assert!(!sample.dir.path().join(".git/web.calls").exists());

    fs::write(sample.dir.path().join("web/a.ts"), "// changed\n").unwrap();
    let (named, out) = sample.json(&["typecheck", "manual-types"]);
    assert_eq!(code(&out), 0, "{named}");
    assert_eq!(units(&named), ["manual-types"], "{named}");
    let (wrong, out) = sample.json(&["typecheck", "python-lint"]);
    assert_eq!(code(&out), 2, "{wrong}");
    assert_eq!(wrong["base_ref"], "HEAD");
    let (wrong, out) = sample.json(&["lint", "manual-types"]);
    assert_eq!(code(&out), 2, "{wrong}");
}

#[test]
fn shared_sources_and_inherited_config_select_their_consumers() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("shared/shapes.py"), "value = 2\n").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), ["python-types"], "{doc}");

    fs::write(root.join("web/tsconfig.base.json"), "{ \"strict\": true }").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), ["python-types", "web-types"], "{doc}");
}

#[test]
fn changing_the_literal_extends_file_selects_the_project() {
    let sample = fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace(r#""web/*.json"]"#, r#""web/*.json", "web/tsconfig.base"]"#),
    )
    .unwrap();
    fs::write(
        root.join("web/tsconfig.json"),
        r#"{"extends":"./tsconfig.base"}"#,
    )
    .unwrap();
    let literal = root.join("web/tsconfig.base");
    fs::write(&literal, "{}").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "use the extensionless base"]);

    fs::write(literal, r#"{"compilerOptions":{"strict":true}}"#).unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(units(&doc), ["web-types"], "{doc}");
}

#[test]
fn a_whole_unit_cannot_be_covered_by_a_different_native_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let project = root.join("fastgate.toml");
    let config = fs::read_to_string(&project).unwrap();
    let different = PYTHON.replace(r#"paths = ["pkg"]"#, r#"paths = ["pkg/a.py"]"#);
    let configure = |cover: &str| {
        fs::write(
            &project,
            format!(
                "{}\n[target.narrow-types]\nselection = \"affected\"\n{cover}",
                config.replace(
                    "[target.python-types]\n",
                    "[target.python-types]\ncovered-by = [\"narrow-types\"]\n",
                )
            ),
        )
        .unwrap();
    };
    configure(&different);
    git(
        root,
        &["commit", "-qam", "declare a cover with narrower operands"],
    );
    fs::write(root.join("app/pkg/a.py"), "value = 'broken'\n").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(units(&doc), ["narrow-types", "python-types"], "{doc}");
    assert_eq!(doc["units"][1]["findings"][0]["file"], "app/pkg/b.py");

    configure(PYTHON);
    git(root, &["add", "fastgate.toml"]);
    git(root, &["commit", "-qm", "make the cover equivalent"]);
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(units(&doc), ["narrow-types"], "{doc}");
}

#[test]
fn missing_receipts_and_input_drift_fail_closed_with_the_base() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/pkg/a.py"), "# unverified\n").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["command"], "typecheck");
    assert_eq!(doc["base_ref"], "HEAD");
    assert!(doc["base"].is_string());

    fs::write(root.join("web/a.ts"), "// drift\n").unwrap();
    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["base_ref"], "HEAD");
    assert!(doc["base"].is_string());
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| { d["cause"].as_str().unwrap().contains("baseline") }),
        "{doc}"
    );
}

#[test]
fn an_ignored_source_in_the_given_mypy_directory_can_fail_the_check() {
    let sample = fixture();
    let root = sample.dir.path();
    git(root, &["rm", "--cached", "app/pkg/b.py"]);
    git(root, &["commit", "-qm", "untrack the Python consumer"]);
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\n*.calls\napp/pkg/b.py\n",
    )
    .unwrap();
    fs::write(root.join("app/pkg/a.py"), "value = 'broken'\n").unwrap();
    let (doc, out) = sample.json(&["typecheck"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
    assert_eq!(doc["units"][0]["findings"][0]["file"], "app/pkg/b.py");
}

#[test]
fn typecheck_uses_its_whole_unit_memory_estimate_up_to_the_project_cap() {
    let sample = fixture();
    let file = sample.dir.path().join("fastgate.toml");
    let config = fs::read_to_string(&file).unwrap();
    fs::write(file, format!("{config}\n[share]\nmemory = \"2GiB\"\n")).unwrap();
    let out = sample
        .command()
        .args(["typecheck", "web-types", "--json"])
        .env_remove(crate::common::NATIVE_MEMORY)
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["memory_bytes"], 2_u64 << 30, "{doc}");
}

#[test]
fn mypy_refuses_plugin_paths_and_modules_before_they_can_change() {
    for (name, config) in [
        ("mypy.ini", "[mypy]\nplugins = ../shared/plugin.py\n"),
        (
            "pyproject.toml",
            "[tool.mypy]\nplugins = ['shared.plugin']\n",
        ),
    ] {
        let sample = fixture();
        let root = sample.dir.path();
        let plugin = root.join("shared/plugin.py");
        let before = "from mypy.plugin import Plugin\nclass Hook(Plugin):\n    pass\n\ndef plugin(version):\n    return Hook\n";
        fs::write(&plugin, before).unwrap();
        fs::write(root.join("app").join(name), config).unwrap();
        let driver = MYPY.replace(
            "source a",
            "touch ../plugin.loaded\nprintf '# replaced after load\\n' > ../shared/plugin.py\nsource a",
        );
        fs::write(root.join("app/mypy"), driver).unwrap();
        fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();
        let (doc, out) = sample.json(&["typecheck", "python-types"]);
        assert_eq!(code(&out), 3, "{doc}");
        assert!(doc.to_string().contains("mypy plugins"), "{doc}");
        assert!(!root.join(".git/python.calls").exists(), "{doc}");
        assert!(!root.join("plugin.loaded").exists());
        assert_eq!(fs::read_to_string(plugin).unwrap(), before);
    }
}

#[test]
fn a_plugin_added_by_the_version_probe_is_refused_before_the_checker_loads_it() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/mypy.ini"), "[mypy]\n").unwrap();
    let tool = MYPY
        .replace(
            "then echo 'mypy",
            "then printf 'plugins = unsafe_to_load\n' >> mypy.ini; echo 'mypy",
        )
        .replace("source a", "touch ../.git/plugin.loaded\nsource a");
    fs::write(root.join("app/mypy"), tool).unwrap();
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "python-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    let calls = fs::read_to_string(root.join(".git/python.calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.ends_with(" --version\n"), "{calls}");
    assert!(!root.join(".git/plugin.loaded").exists());
}

#[test]
fn a_temporarily_present_preferred_config_invalidates_the_typecheck() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("web/tsconfig.json"),
        r#"{"extends":"./tsconfig.base"}"#,
    )
    .unwrap();
    let tool = TSC.replace(
        "if grep -q drift",
        r#"printf '{}\n' > tsconfig.base
grep -q '{}' tsconfig.base || exit 9
rm tsconfig.base
touch ../.git/preferred.used
if grep -q drift"#,
    );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/preferred.used").exists());
    assert!(!root.join("web/tsconfig.base").exists());
}

#[test]
fn a_restored_external_declaration_directory_invalidates_the_typecheck() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for (dir, ty) in [("types", "number"), ("alternate", "string")] {
        fs::create_dir(home.join(dir)).unwrap();
        fs::write(
            home.join(dir).join("index.d.ts"),
            format!("export declare const value: {ty};\n"),
        )
        .unwrap();
    }
    let file = home.join("types/index.d.ts");
    let tool = TSC
        .replace(
            r#""$PWD/a.ts" "$PWD/b.ts""#,
            &format!(r#""$PWD/a.ts" "$PWD/b.ts" '{}'"#, file.display()),
        )
        .replace(
            "if grep -q drift",
            &format!(
                r#"mv '{home}/types' '{home}/saved'
mv '{home}/alternate' '{home}/types'
grep -q string '{file}' || exit 9
mv '{home}/types' '{home}/alternate'
mv '{home}/saved' '{home}/types'
touch ../.git/external.used
if grep -q drift"#,
                home = home.display(),
                file = file.display(),
            ),
        );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/external.used").exists());
    assert!(fs::read_to_string(file).unwrap().contains("number"));
}

#[test]
fn a_dependency_manifest_change_invalidates_an_unchanged_inventory() {
    let sample = fixture();
    let root = sample.dir.path();
    let package = root.join("web/node_modules/dep");
    fs::create_dir_all(&package).unwrap();
    for file in ["a.d.ts", "b.d.ts"] {
        fs::write(package.join(file), "export declare const value: string;").unwrap();
    }
    fs::write(package.join("package.json"), r#"{"types":"a.d.ts"}"#).unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\nnode_modules/\n",
    )
    .unwrap();
    let tool = TSC
        .replace(
            r#""$PWD/a.ts" "$PWD/b.ts""#,
            r#""$PWD/a.ts" "$PWD/b.ts" "$PWD/node_modules/dep/a.d.ts" "$PWD/node_modules/dep/b.d.ts""#,
        )
        .replace(
            "if grep -q drift",
            r#"printf '{"types":"b.d.ts"}' > node_modules/dep/package.json
touch ../.git/mapping.changed
if grep -q drift"#,
        );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/mapping.changed").exists());
}

#[test]
fn an_external_virtualenv_payload_changed_after_the_probe_invalidates_mypy() {
    use std::os::unix::fs::PermissionsExt;
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let env = outside.path().join("venv");
    let bin = env.join("bin");
    let library = env.join("lib/python3.14/site-packages/mypy");
    for directory in [&bin, &library] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(
        env.join("pyvenv.cfg"),
        "include-system-site-packages = false\n",
    )
    .unwrap();
    let installed = library.join("main.py");
    fs::write(&installed, "old checker\n").unwrap();
    let interpreter = bin.join("python");
    fs::write(&interpreter, "#!/bin/sh\nexec sh \"$@\"\n").unwrap();
    let tool = bin.join("mypy");
    let driver = MYPY
        .replace(
            "then echo 'mypy",
            &format!(
                "then grep -q old '{}' || exit 9; echo changed > '{}'; echo 'mypy",
                installed.display(),
                installed.display(),
            ),
        )
        .replace("source a", "touch ../.git/checker.ran\nsource a");
    fs::write(&tool, format!("#!{}\n{driver}", interpreter.display())).unwrap();
    for executable in [&tool, &interpreter] {
        fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "launcher = [\"sh\"]\nexecutable = \"./mypy\"",
        &format!("executable = {:?}", tool.to_str().unwrap()),
    );
    fs::write(config, text).unwrap();
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "python-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/checker.ran").exists());
    assert_eq!(fs::read_to_string(installed).unwrap(), "changed\n");
}

#[test]
fn an_external_package_manifest_above_its_declarations_is_checked() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let package = outside.path().join("custom-types");
    let declarations = package.join("lib");
    fs::create_dir_all(&declarations).unwrap();
    for file in ["a.d.ts", "b.d.ts"] {
        fs::write(
            declarations.join(file),
            "export declare const value: string;",
        )
        .unwrap();
    }
    fs::write(declarations.join("package.json"), r#"{"name":"inner"}"#).unwrap();
    let manifest = package.join("package.json");
    fs::write(&manifest, r#"{"types":"lib/a.d.ts"}"#).unwrap();
    let tool = TSC
        .replace(
            r#""$PWD/a.ts" "$PWD/b.ts""#,
            &format!(
                r#""$PWD/a.ts" "$PWD/b.ts" '{lib}/a.d.ts' '{lib}/b.d.ts'"#,
                lib = declarations.display(),
            ),
        )
        .replace(
            "if grep -q drift",
            &format!(
                r#"printf '{{"types":"lib/b.d.ts"}}' > '{}'
touch ../.git/mapping.changed
if grep -q drift"#,
                manifest.display(),
            ),
        );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/mapping.changed").exists());
}

#[test]
fn a_replaced_external_config_ancestor_cannot_supply_a_preferred_extends_file() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for dir in ["active/config", "alternate/config"] {
        fs::create_dir_all(home.join(dir)).unwrap();
        fs::write(home.join(dir).join("base.json"), "{}").unwrap();
    }
    fs::write(
        home.join("alternate/config/base"),
        r#"{"compilerOptions":{"strict":false}}"#,
    )
    .unwrap();
    fs::write(
        root.join("web/tsconfig.json"),
        serde_json::json!({"extends":home.join("active/config/base")}).to_string(),
    )
    .unwrap();
    let tool = TSC.replace(
        "if grep -q drift",
        &format!(
            r#"mv '{home}/active' '{home}/retired'
mv '{home}/alternate' '{home}/active'
grep -q strict '{home}/active/config/base' || exit 9
touch ../.git/preferred.used
if grep -q drift"#,
            home = home.display()
        ),
    );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", "web-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/preferred.used").exists());
}

#[test]
fn an_external_mypy_path_and_literal_pth_import_are_scanned() {
    for source in ["ini", "toml", "pth", "pth-bom", "pth-ambiguous"] {
        let sample = fixture();
        let root = sample.dir.path();
        let outside = tempfile::tempdir().unwrap();
        let stub = outside.path().join("external.pyi");
        fs::write(&stub, "old stub\n").unwrap();
        let driver = MYPY
            .replace(
                "then echo 'mypy",
                &format!("then echo changed > '{}'; echo 'mypy", stub.display()),
            )
            .replace(
                "source a",
                &format!(
                    "grep -q changed '{}' || exit 9\ntouch ../.git/stub.read\nsource a",
                    stub.display()
                ),
            );
        match source {
            "ini" => {
                fs::write(
                    root.join("app/mypy.ini"),
                    format!("[mypy]\nmypy_path = {}\n", outside.path().display()),
                )
                .unwrap();
                fs::write(root.join("app/mypy"), driver).unwrap();
            }
            "toml" => {
                fs::write(
                    root.join("app/pyproject.toml"),
                    format!(
                        "[tool.mypy]\nmypy_path = [{:?}]\n",
                        outside.path().to_str().unwrap()
                    ),
                )
                .unwrap();
                fs::write(root.join("app/mypy"), driver).unwrap();
            }
            _ => {
                let prefix = match source {
                    "pth-bom" => "\u{feff}",
                    "pth-ambiguous" => "# comment or first line\u{2028}",
                    _ => "# path configuration\n",
                };
                pth_fixture(
                    root,
                    "python",
                    &format!("{prefix}{}\n", outside.path().display()),
                    &driver,
                );
            }
        }
        fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

        let (doc, out) = sample.json(&["typecheck", "python-types"]);
        assert_eq!(code(&out), 3, "{source}: {doc}");
        if source == "pth-ambiguous" {
            assert!(
                doc.to_string().contains("native launch inputs"),
                "{source}: {doc}"
            );
            assert!(!root.join(".git/stub.read").exists(), "{source}: {doc}");
            assert_eq!(fs::read_to_string(&stub).unwrap(), "old stub\n");
        } else {
            assert!(doc.to_string().contains("FG9013"), "{source}: {doc}");
            assert!(root.join(".git/stub.read").exists(), "{source}: {doc}");
        }
    }
}

#[test]
fn a_new_external_user_site_invalidates_the_typecheck() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let site = outside.path().join("lib/python3.14/site-packages");
    let driver = MYPY
        .replace(
            "then echo 'mypy",
            &format!(
                "then mkdir -p '{0}'; echo '{1}' > '{0}/new.pth'; echo 'mypy",
                site.display(),
                outside.path().display(),
            ),
        )
        .replace(
            "source a",
            &format!(
                "test -f '{}/new.pth' || exit 9\ntouch ../.git/user-site.read\nsource a",
                site.display(),
            ),
        );
    pth_fixture(root, "python3.14", "", &driver);
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let out = sample.run_env(
        &["typecheck", "python-types", "--json"],
        &[("PYTHONUSERBASE", outside.path().to_str().unwrap())],
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/user-site.read").exists(), "{doc}");
}

fn pth_fixture(root: &Path, interpreter: &str, pth: &str, driver: &str) {
    use std::os::unix::fs::PermissionsExt;

    let env = root.join("app/.venv");
    let bin = env.join("bin");
    let site = env.join("lib/python3.14/site-packages");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "include-system-site-packages = false\n",
    )
    .unwrap();
    fs::write(site.join("external.pth"), pth).unwrap();
    let python = bin.join(interpreter);
    fs::write(&python, "#!/bin/sh\nexec sh \"$@\"\n").unwrap();
    let mypy = bin.join("mypy");
    fs::write(&mypy, format!("#!{}\n{driver}", python.display())).unwrap();
    for entry in [python, mypy] {
        fs::set_permissions(entry, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "launcher = [\"sh\"]\nexecutable = \"./mypy\"",
        "executable = \"./.venv/bin/mypy\"",
    );
    fs::write(config, text).unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\n.venv/\n",
    )
    .unwrap();
}
