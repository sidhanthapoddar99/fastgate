//! Every language runner asks its tools questions, such as their version, before the steps run. For
//! a target whose `cwd` a step makes, a fresh checkout has no such folder yet, so the questions
//! are asked from the nearest folder that is there, and the target starts once the steps ran.
use super::*;

/// The step `view` copies each changed file of `src` into `made/view`, which Git and fastgate ignore, and `inview` is a
/// `runner` target that starts there; `plain` needs the step too and starts at the root. `keys` are more lines of the target; `files` are committed.
fn project(runner: &str, keys: &str, files: &[(&str, &str)]) -> Sample {
    let s = Sample::new();
    let text = format!(
        "[boundary.fixture]\npaths=['**']\n[step.view]\ncommand=['sh','-ec','cd src; for f in $(find . -type f); do mkdir -p ../made/view/${{f%/*}}; cmp -s $f ../made/view/$f || cp $f ../made/view/$f; done']\n\
[target.plain]\nneeds=['view']\nrunner='command'\ncommand=['true']\n\
[target.inview]\nneeds=['view']\nrunner='{runner}'\ncwd='made/view'\n{keys}\n"
    );
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    for (name, text) in files {
        s.write(name, text);
    }
    s.write(".gitignore", "made\n");
    s.write(".fastignore", "made\n");
    common::commit(s.dir.path(), "a target in a folder that a step makes");
    s
}

/// A cold run passes `inview` with its evidence before and after the steps, and the next run
/// reuses that pass. fastgate starts with the installed tools' homes, so Cargo and Go find them.
fn starts_cold_and_reuses(s: &Sample) {
    starts_cold_and_reuses_with(s, &[]);
}

/// [`starts_cold_and_reuses`] with `env` added to the run's own variables, and no GOFLAGS or
/// GOENV of this process's own.
fn starts_cold_and_reuses_with(s: &Sample, env: &[(&str, &str)]) {
    let run = |reuses: bool| {
        let mut command = s.kept_command();
        let (name, value) = common::FIXED_QUEUE;
        let command = command.env_remove("GOFLAGS").env_remove("GOENV");
        let out = command.args(["run", "--cache", "--json"]).env(name, value);
        let out = out.envs(env.iter().copied());
        let out = out.output().expect("fastgate runs");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(common::target(&doc, "plain")["status"], "passed", "{doc}");
        let row = common::target(&doc, "inview");
        assert_eq!(row["status"], "passed", "{doc}");
        assert_ne!(row["cache"]["preparation"]["outcome"], "unproven", "{doc}");
        assert_eq!(row["reused"].is_null(), !reuses, "{doc}");
    };
    run(false);
    run(true);
}

/// Bun is asked its version in `cwd`. The stand-in answers it, and passes one case.
#[test]
fn a_bun_target_in_a_made_folder_starts_on_a_fresh_checkout() {
    let bin = tempfile::tempdir().unwrap();
    let report = r#"<testsuites tests="1"><testsuite name="a.test.ts" file="a.test.ts" tests="1"><testcase name="adds" classname="" time="0.1" file="a.test.ts"/></testsuite></testsuites>"#;
    let bun = format!(
        "#!/bin/sh\ntest \"$*\" != --version || {{ echo 1.4.5; exit; }}\n\
for word; do case $word in --reporter-outfile=*) out=${{word#*=}} ;; esac; done\n\
echo 'bun test v1.4.5 (abc)'\nprintf '%s' '{report}' > \"$out\"\nprintf 'a.test.ts:\\n(pass) adds\\n' >&2\n"
    );
    common::write_script(&bin.path().join("bun"), &bun);
    let path = format!(
        "env = {{ PATH = '{}:/usr/bin:/bin' }}",
        bin.path().display()
    );
    let files = [
        ("src/a.test.ts", ""),
        ("src/package.json", "{\"private\":true}"),
    ];
    starts_cold_and_reuses(&project("bun", &path, &files));
}

/// Go is asked its version and settings in `cwd`. The module stays at the root, so Go can list it
/// before the steps, and the step makes the package that the target tests.
#[test]
fn a_go_target_in_a_made_folder_starts_on_a_fresh_checkout() {
    let env = "[target.inview.env]\nGOENV = 'off'\nGOFLAGS = ''\nGOTOOLCHAIN = 'local'";
    let files = [
        ("go.mod", "module example.test/made\n\ngo 1.24\n"),
        (
            "src/made_test.go",
            "package made\n\nimport \"testing\"\n\nfunc TestMade(t *testing.T) {}\n",
        ),
    ];
    starts_cold_and_reuses(&project("go", env, &files));
}

/// Cargo is asked its version and the package's metadata in `cwd`. The package stays at the root,
/// where the runner reads its manifest, and its tests start in the folder the step makes.
#[test]
fn a_rust_target_in_a_made_folder_starts_on_a_fresh_checkout() {
    let manifest = "[package]\nname = 'made'\nversion = '0.1.0'\nedition = '2021'\n\n[workspace]\n";
    let lock = "version = 4\n\n[[package]]\nname = \"made\"\nversion = \"0.1.0\"\n";
    let files = [
        ("Cargo.toml", manifest),
        ("Cargo.lock", lock),
        ("src/lib.rs", "#[test]\nfn made() {}\n"),
    ];
    starts_cold_and_reuses(&project("rust", "", &files));
}

/// The Python is asked its version and where its packages are in `cwd`.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_pytest_target_in_a_made_folder_starts_on_a_fresh_checkout() {
    let python = std::env::var("FG_PYTEST_PYTHON")
        .expect("requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist");
    let keys = format!("executable = '{python}'");
    let files = [("src/test_made.py", "def test_made():\n    pass\n")];
    starts_cold_and_reuses(&project("pytest", &keys, &files));
}

/// A command that names a container image keys the GOFLAGS that Go on PATH would fill in, and Go
/// is asked them in `cwd`. Its stand-in answers by folder, so a question asked in the wrong one
/// shows, and it needs no Go installed.
#[test]
fn an_image_backed_command_in_a_made_folder_starts_on_a_fresh_checkout() {
    let dir = tempfile::tempdir().unwrap();
    common::fixture::container_step(dir.path());
    let go = "#!/bin/sh\ntest \"$1 $2\" = 'env GOFLAGS' || exit 2\n\
case $PWD in */made/view) echo -p=2 ;; *) echo -p=3 ;; esac\n";
    common::write_script(&dir.path().join("go"), go);
    let keys = "command=['sh','-c','true']\ncontainer-images=['fixture:1']";
    let s = project("command", keys, &[("src/keep", "")]);
    let path = format!("{}:/usr/bin:/bin", dir.path().display());
    starts_cold_and_reuses_with(&s, &[("PATH", &path)]);
}
