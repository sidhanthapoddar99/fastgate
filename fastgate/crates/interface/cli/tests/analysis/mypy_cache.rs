//! mypy's cache key, driven through the real command with a mypy that uses the cache folder it is
//! given, the way the pinned version does.

use crate::common::{LIGHT_JOBS, Sample, code, git, git_command, guard_off, stdout};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Keeps each file in its cache and answers the next run from it, as mypy 2.4.1 does.
const MYPY: &str = r#"
test -z "$MYPY_CACHE_DIR" || exit 9
printf '%s\n' "$*" >> ../.git/mypy.calls
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
names=
for word in "$@"; do
    case "$word" in --cache-dir=*) cache=${word#--cache-dir=} ;; *.py) names="$names ${word%.py}" ;; esac
done
nodes=0 modules=0
for name in $names; do
    echo "LOG:  Found source: BuildSource(path='$name.py', module='$name', has_text=False, base_dir='.', followed=False)" >&2
done
for name in $names; do
    nodes=$((nodes + 1))
    if [ "$cache" != /dev/null ] && [ -e "$cache/$name.meta.ff" ]; then
        echo "LOG:  Metadata fresh for $name: file $name.py" >&2
    else
        echo "LOG:  Parsing $name.py ($name)" >&2
        if [ "$cache" != /dev/null ]; then touch "$cache/$name.meta.ff"; fi
        modules=$((modules + 1))
    fi
done
echo "LOG:  Loaded graph with $nodes nodes (0.002 sec)" >&2
echo "LOG:  Build finished in 0.001 seconds with $modules modules, and 0 errors" >&2
"#;

/// The check of the boundary, and the boundary itself.
const UNIT: &str = "app.typecheck";
const APP: &str = ".fastgate/boundaries/app.yaml";
const CHECKED: &str = "language: python\nroot: app\npaths: [app/a.py, app/b.py]\nlint: false\n";

const TOOL: &str = "tools: { typecheck: { name: mypy, version: 2.4.1, run: [sh, ./mypy] } }\n";
const ON: &str = "mypy-incremental: true\n";

fn fixture(settings: &str) -> Sample {
    let sample = Sample::with_config(&[
        ("languages/python.yaml", &format!("{TOOL}{settings}")),
        ("boundaries/app.yaml", CHECKED),
    ]);
    let root = sample.dir.path();
    for (file, text) in [
        ("app/mypy", MYPY),
        ("app/a.py", "a = 1\n"),
        ("app/b.py", "b = 1\n"),
        (".git/info/exclude", ".fastgate-settings/\n"),
    ] {
        crate::common::write(root, file, text);
    }
    git(root, &["add", ".fastgate", "app"]);
    git(root, &["commit", "-qm", "configure mypy"]);
    // Only a change gives a unit work, and an edit as new as the run leaves no cache behind.
    for name in ["app/a.py", "app/b.py"] {
        let edited = fs::File::create(root.join(name)).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(60);
        edited.set_modified(long_ago).unwrap();
    }
    sample
}

/// The last check mypy was asked for.
fn last_call(sample: &Sample) -> String {
    let calls = fs::read_to_string(sample.dir.path().join(".git/mypy.calls")).unwrap();
    let last = calls.lines().rfind(|line| !line.contains("--version"));
    last.expect("mypy checked something").to_owned()
}

/// A new name in the checkout, which mypy does not open. It ends the pass of the check, which would
/// answer in mypy's place, and leaves mypy's cache as it is.
fn end_the_pass(sample: &Sample) {
    let calls = fs::read_to_string(sample.dir.path().join(".git/mypy.calls")).unwrap_or_default();
    sample.write(&format!("notes/{}.txt", calls.lines().count()), "");
}

/// How many modules a check took from the cache.
fn cached(sample: &Sample, args: &[&str]) -> Value {
    cached_on(sample, args, &std::env::var("PATH").unwrap())
}

/// As [`cached`], with `search` as the shell's `PATH`.
fn cached_on(sample: &Sample, args: &[&str], search: &str) -> Value {
    end_the_pass(sample);
    // mypy would keep its cache here, whatever its arguments say.
    let env = &[("MYPY_CACHE_DIR", ".mypy_cache"), ("PATH", search)];
    let (doc, output) = sample.json_env(&[&["typecheck", UNIT], args].concat(), env);
    assert_eq!(code(&output), 0, "{doc}");
    doc["units"][0]["cached"].clone()
}

/// Every change to the checkout, with the files Git ignores and without those of
/// [`end_the_pass`].
fn changes(root: &Path) -> String {
    let status = ["status", "--porcelain", "--ignored", "-uall"];
    let changes = stdout(&git_command(root, &status).output().expect("git runs"));
    let changes = changes.lines().filter(|line| !line.contains("notes/"));
    changes.collect::<Vec<_>>().join("\n")
}

/// fastgate never opens a program in such a folder, so nothing says which copy left a cache.
#[test]
fn a_mypy_from_a_private_folder_neither_leaves_nor_takes_a_cache() {
    let sample = fixture(ON);
    let outside = tempfile::tempdir().unwrap();
    let private = outside.path().join(".env/bin");
    fs::create_dir_all(&private).unwrap();
    crate::common::write_script(&private.join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    let search = std::env::var("PATH").unwrap();
    let search = format!("{}:{search}", private.display());
    for _ in 0..2 {
        assert_eq!(cached_on(&sample, &[], &search), Value::Null);
    }
    assert_eq!(
        cached(&sample, &[]),
        Value::Null,
        "what the private one left"
    );
    assert_eq!(cached(&sample, &[]), json!(2));
    assert_eq!(cached_on(&sample, &[], &search), Value::Null);
    assert_eq!(cached(&sample, &[]), json!(2), "its own cache stands");
}

#[test]
fn mypys_cache_lives_in_the_home_and_answers_the_next_check() {
    let sample = fixture(ON);
    let before = changes(sample.dir.path());
    assert_eq!(cached(&sample, &[]), Value::Null);
    let first = last_call(&sample);
    assert_eq!(cached(&sample, &[]), json!(2));
    assert_eq!(last_call(&sample), first, "one folder for one checkout");
    assert_eq!(changes(sample.dir.path()), before, "a check writes nothing");
    let home = sample.home.path().canonicalize().unwrap();
    let dir = first
        .split([' ', '='])
        .find(|word| word.starts_with(home.to_str().unwrap()));
    let dir = PathBuf::from(dir.expect("a folder of the home"));
    assert!(dir.join("a.meta.ff").is_file(), "{dir:?}");
    end_the_pass(&sample);
    let text = stdout(&sample.run(&["typecheck", UNIT]));
    assert!(text.contains("2 modules from its own cache"), "{text}");
    let off = ["--set", "languages.python.mypy-incremental=false"];
    assert_eq!(cached(&sample, &off), Value::Null);
    sample.write(".fastgate/fastgate.yaml", "checks: { reuse: false }\n");
    for _ in 0..2 {
        assert_eq!(cached(&sample, &[]), Value::Null);
    }
}

/// mypy leaves some options out of its own key.
#[test]
fn a_changed_config_or_unit_empties_mypys_cache() {
    let sample = fixture(ON);
    let root = sample.dir.path();
    let config = |text: &str| fs::write(root.join("app/mypy.ini"), text).unwrap();
    config("[mypy]\n");
    assert_eq!(cached(&sample, &[]), Value::Null);
    assert_eq!(cached(&sample, &[]), json!(2));
    config("[mypy]\nwarn_redundant_casts = True\n");
    assert_eq!(cached(&sample, &[]), Value::Null);
    assert_eq!(cached(&sample, &[]), json!(2));
    sample.write(APP, &CHECKED.replace("app/a.py, ", ""));
    assert_eq!(cached(&sample, &[]), Value::Null);
}

#[test]
fn a_gate_names_the_answers_from_mypys_cache_and_no_cache_takes_none() {
    if guard_off() {
        return;
    }
    let sample = fixture(ON);
    sample.machine("cpu=2 memory=1GiB");
    let test = "custom:\n  t: { type: test, run: ['true'], reads: [] }\n";
    sample.write(APP, &format!("{CHECKED}{test}"));
    let gate = |args: &[&str]| {
        end_the_pass(&sample);
        let out = sample.run_env(&[&["gate"], args].concat(), &[LIGHT_JOBS]);
        stdout(&out)
    };
    let named = "  app.typecheck: 2 modules from its own cache\n";
    gate(&[]);
    let text = gate(&[]);
    assert!(text.contains(named), "{text}");
    let text = gate(&["--no-cache"]);
    assert!(!text.contains("from its own cache"), "{text}");
    assert!(last_call(&sample).contains("--no-incremental --cache-dir=/dev/null"));
}

/// mypy fills its cache before fastgate can read what it reported.
#[test]
fn a_refused_run_leaves_no_answer_in_mypys_cache() {
    let sample = fixture(ON);
    let strange = format!("{MYPY}echo 'LOG:  something fastgate cannot read' >&2\n");
    let tool = sample.dir.path().join("app/mypy");
    fs::write(&tool, strange).unwrap();
    let (doc, output) = sample.json(&["typecheck", UNIT]);
    assert_eq!(code(&output), 3, "{doc}");
    fs::write(&tool, MYPY).unwrap();
    assert_eq!(cached(&sample, &[]), Value::Null);
}

#[test]
fn an_answer_from_a_cache_the_config_keeps_off_is_no_pass() {
    let sample = fixture("");
    let always = MYPY.replace("if [ \"$cache\" != /dev/null ] && [ -e", "if [ ! -e");
    assert_ne!(always, MYPY);
    fs::write(sample.dir.path().join("app/mypy"), always).unwrap();
    let (doc, output) = sample.json(&["typecheck", UNIT]);
    assert_eq!(code(&output), 3, "{doc}");
    let why = "a cache the config keeps off";
    assert!(doc.to_string().contains(why), "{doc}");
}
