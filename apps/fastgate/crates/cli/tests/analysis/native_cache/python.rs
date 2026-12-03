mod uv;

use super::{Sample, commit, decision, fs, git, invoke, run};
use crate::common::warm::until_hit;

const MYPY: &str = r#"
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
echo "LOG:  Found source: BuildSource(path='pkg/a.py', module='a', has_text=False, base_dir='pkg', followed=False)" >&2
stub="${MYPYPATH:-${PYTHONPATH:-.venv/lib/python3.14/site-packages}}/dep.pyi"
if [ -f mypy.ini ]; then stub="$(sed -n 's/^mypy_path = //p' mypy.ini)/dep.pyi"; fi
if grep -q broken "$stub"; then
  echo '{"file":"pkg/a.py","line":1,"column":0,"message":"imported function has the wrong type","code":"arg-type","severity":"error"}'
  echo 'LOG:  Build finished in 0.001 seconds with 1 modules, and 1 errors' >&2
  exit 1
fi
echo 'LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors' >&2
"#;

const CONFIG: &str = r#"
[project]
id = "native-cache-python"
[share]
memory = "512MiB"
[target.app-types]
rung = "typecheck"
runner = "mypy"
root = "app"
paths = ["pkg"]
launcher = ["sh"]
executable = "./.venv/bin/mypy"
version = "2.4.1"
reads = ["app/pkg/**"]
cache-inputs = "declared"
"#;

fn fixture(external_root: Option<&std::path::Path>) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    for dir in [
        "app/pkg",
        "app/.venv/bin",
        "app/.venv/lib/python3.14/site-packages",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (path, content) in [
        ("app/.gitignore", ".venv/\n"),
        ("app/pkg/a.py", "from dep import f\nf(1)\n"),
        (
            "app/.venv/pyvenv.cfg",
            "include-system-site-packages = false\n",
        ),
        ("app/.venv/bin/mypy", MYPY),
        ("fastgate.toml", CONFIG),
    ] {
        fs::write(root.join(path), content).unwrap();
    }
    if let Some(path) = external_root {
        fs::write(
            root.join("app/mypy.ini"),
            format!("[mypy]\nmypy_path = {}\n", path.display()),
        )
        .unwrap();
    }
    commit(root);
    sample
}

#[test]
fn installed_mypy_site_packages_invalidate_an_identical_console_script() {
    let sample = fixture(None);
    let root = sample.dir.path();
    let stub = root.join("app/.venv/lib/python3.14/site-packages/dep.pyi");
    fs::write(&stub, "def f(x: int) -> int: ...").unwrap();
    until_hit(
        &sample,
        &[],
        || run(&sample, root, "0", 0, &[]),
        |doc| decision(doc, "app-types") == "hit",
    );
    fs::write(stub, "def f(x: str) -> int: ... # broken").unwrap();
    let edited = run(&sample, root, "0", 1, &[]);
    assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
}

#[test]
fn each_external_mypy_import_root_can_invalidate_the_pass() {
    for mechanism in ["mypy_path", "MYPYPATH", "PYTHONPATH"] {
        let search = tempfile::tempdir().unwrap();
        let sample = fixture((mechanism == "mypy_path").then_some(search.path()));
        let root = sample.dir.path();
        let env: Vec<_> = (mechanism != "mypy_path")
            .then_some((mechanism, search.path()))
            .into_iter()
            .collect();
        let stub = search.path().join("dep.pyi");
        fs::write(&stub, "def f(x: int) -> int: ...").unwrap();
        until_hit(
            &sample,
            &[search.path()],
            || invoke(&sample, root, "0", 0, &[], &env),
            |doc| decision(doc, "app-types") == "hit",
        );
        fs::write(stub, "def f(x: str) -> int: ... # broken").unwrap();
        let edited = invoke(&sample, root, "0", 1, &[], &env);
        assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
    }
}

#[test]
fn git_core_excludesfile_cannot_hide_a_newly_eligible_ty_input() {
    let sample = fixture(None);
    let root = sample.dir.path();
    let path = root.join("fastgate.toml");
    let config = CONFIG
        .replace("mypy", "ty")
        .replace("./.venv/bin/ty", "./ty")
        .replace("2.4.1", "1.0.0");
    fs::write(path, config).unwrap();
    let ty = include_str!("../../../../lint/tests/fakes/ty.sh");
    let ty = ty
        .replace(
            "log 'INFO Indexed 1 file(s) in 0.001s'",
            r#"
shared=0
if [ -f pkg/b.py ] && ! git check-ignore -q -- pkg/b.py; then shared=1; fi
log "INFO Indexed $((1+shared)) file(s) in 0.001s"
"#,
        )
        .replace(
            "  log 'DEBUG Checking all files took 0.001s'",
            r#"
  if [ "$shared" = 1 ]; then log "DEBUG Checking file '$PWD/pkg/b.py'"; fi
  log 'DEBUG Checking all files took 0.001s'
"#,
        )
        .replace(
            "elif grep -q broken pkg/a.py; then",
            "elif [ \"$shared\" = 1 ] && grep -q broken pkg/b.py; then",
        )
        .replace("file://%s/pkg/a.py", "file://%s/pkg/b.py");
    fs::write(root.join("app/ty"), ty).unwrap();
    let global = tempfile::tempdir().unwrap();
    let exclude = global.path().join("exclude");
    fs::write(&exclude, "b.py\n").unwrap();
    git(
        root,
        &[
            "config",
            "--local",
            "core.excludesFile",
            exclude.to_str().unwrap(),
        ],
    );
    fs::write(root.join("app/pkg/b.py"), "x: int = 'broken'\n").unwrap();
    until_hit(
        &sample,
        &[global.path()],
        || run(&sample, root, "0", 0, &[]),
        |doc| decision(doc, "app-types") == "hit",
    );
    fs::write(exclude, "").unwrap();
    let edited = run(&sample, root, "0", 1, &[]);
    assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
}
