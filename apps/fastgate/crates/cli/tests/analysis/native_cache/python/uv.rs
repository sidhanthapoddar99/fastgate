use super::{CONFIG, Sample, commit, decision, fs, invoke};
use crate::common::warm::until_hit;
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const MYPY: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
echo "LOG:  Found source: BuildSource(path='pkg/a.py', module='a', has_text=False, base_dir='pkg', followed=False)" >&2
environment="$(cd "$(dirname "$0")/.." && pwd -P)"
stub="${MYPYPATH:-$environment/lib/python3.14/site-packages}/dep.pyi"
echo "LOG:  Parsing $stub (dep)" >&2
if grep -q 'x: str' "$stub"; then
  echo '{"file":"pkg/a.py","line":2,"column":0,"message":"Argument has incompatible type int; expected str","code":"arg-type","severity":"error"}'
  echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 1 errors' >&2
  exit 1
fi
echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors' >&2
"#;

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn environment(path: &Path) -> PathBuf {
    let bin = path.join("bin");
    let site = path.join("lib/python3.14/site-packages");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::write(
        path.join("pyvenv.cfg"),
        "include-system-site-packages = false\n",
    )
    .unwrap();
    executable(&bin.join("mypy"), MYPY);
    let stub = site.join("dep.pyi");
    fs::write(&stub, "def f(x: int) -> int: ...\n").unwrap();
    stub
}

fn fixture() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("api/pkg")).unwrap();
    fs::write(root.join("api/.gitignore"), ".venv/\n").unwrap();
    fs::write(root.join("api/pkg/a.py"), "from dep import f\nf(1)\n").unwrap();
    fs::write(
        root.join("api/pyproject.toml"),
        "[project]\nname = \"api\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let config = CONFIG.replace("app", "api").replace(
        "launcher = [\"sh\"]\nexecutable = \"./.venv/bin/mypy\"",
        "launcher = [\"uv\", \"run\"]",
    );
    fs::write(root.join("fastgate.toml"), config).unwrap();
    environment(&root.join("api/.venv"));
    commit(root);
    sample
}

fn path_with(uv: &Path) -> PathBuf {
    PathBuf::from(std::env::join_paths([uv, Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
}

fn assert_refused(report: &serde_json::Value, reason: &str) {
    assert_eq!(decision(report, "api-types"), "unkeyable", "{report}");
    assert!(
        report["cache"][0]["why"].as_str().unwrap().contains(reason),
        "{report}"
    );
}

#[test]
fn uv_project_environment_cannot_reuse_a_pass_after_its_stub_changes() {
    let sample = fixture();
    let root = sample.dir.path();
    let external = tempfile::tempdir().unwrap();
    let stub = environment(external.path());
    let bin = tempfile::tempdir().unwrap();
    // A native executable named uv with the same dispatch as uv run for this fixture.
    executable(
        &bin.path().join("uv"),
        r#"#!/bin/sh
test "$1" = run || exit 2
shift
exec "${UV_PROJECT_ENVIRONMENT:-.venv}/bin/$@"
"#,
    );
    let path = path_with(bin.path());
    let env = [
        ("PATH", path.as_path()),
        ("UV_PROJECT_ENVIRONMENT", external.path()),
    ];

    let first = invoke(&sample, root, "0", 0, &[], &env);
    fs::write(stub, "def f(x: str) -> int: ...\n").unwrap();
    let native = invoke(&sample, root, "0", 1, &["--no-cache"], &env);
    assert!(native.to_string().contains("arg-type"), "{native}");
    let repeat = invoke(&sample, root, "0", 1, &[], &env);
    assert!(repeat.to_string().contains("arg-type"), "{repeat}");
    assert_refused(&first, "UV_PROJECT_ENVIRONMENT");
    assert_refused(&repeat, "UV_PROJECT_ENVIRONMENT");
}

#[test]
fn uv_dispatch_overrides_force_fresh_checks_with_named_reasons() {
    let sample = fixture();
    let root = sample.dir.path();
    let bin = tempfile::tempdir().unwrap();
    executable(
        &bin.path().join("uv"),
        "#!/bin/sh\nshift\nexec \".venv/bin/$@\"\n",
    );
    let path = path_with(bin.path());
    let imports = tempfile::tempdir().unwrap();
    fs::write(
        imports.path().join("dep.pyi"),
        "def f(x: int) -> int: ...\n",
    )
    .unwrap();
    let mypy = MYPY
        .replace(
            "environment=",
            "echo 'LOG:  Parsing pkg (pkg)' >&2\nenvironment=",
        )
        .replace("2 modules", "3 modules");
    executable(&root.join("api/.venv/bin/mypy"), &mypy);
    let default = [("PATH", path.as_path()), ("MYPYPATH", imports.path())];
    until_hit(
        &sample,
        &[bin.path(), imports.path()],
        || invoke(&sample, root, "0", 0, &[], &default),
        |doc| decision(doc, "api-types") == "hit",
    );

    let value = Path::new("1");
    for (var, setting) in [
        ("UV_ACTIVE", value),
        ("UV_PYTHON", Path::new("3.14")),
        ("UV_NO_PROJECT", value),
        ("UV_ISOLATED", value),
    ] {
        let mut env = default.to_vec();
        env.push((var, setting));
        if var == "UV_ACTIVE" {
            env.push(("VIRTUAL_ENV", root));
        }
        assert_refused(&invoke(&sample, root, "0", 0, &[], &env), var);
    }
}

#[test]
fn mypy_cannot_save_a_pass_with_a_reported_dependency_from_an_unstamped_environment() {
    let sample = fixture();
    let root = sample.dir.path();
    let external = tempfile::tempdir().unwrap();
    let stub = environment(external.path());
    let bin = tempfile::tempdir().unwrap();
    // Dispatch to a parent environment whose resolution was not visible in launch settings.
    let script = format!(
        "#!/bin/sh\nshift\nexec '{}/bin/'\"$@\"\n",
        external.path().display()
    );
    executable(&bin.path().join("uv"), &script);
    let path = path_with(bin.path());
    let env = [("PATH", path.as_path())];
    let first = invoke(&sample, root, "0", 0, &[], &env);
    assert_refused(&first, "unbound runtime");
    fs::write(stub, "def f(x: str) -> int: ...\n").unwrap();
    let updated = invoke(&sample, root, "0", 1, &[], &env);
    assert!(updated.to_string().contains("arg-type"), "{updated}");
    assert_refused(&updated, "unbound runtime");
}
