//! Typechecks that their last pass answers, with tools that log each check and say what they read
//! the way the pinned versions do.

mod bun;
mod checker;
mod first_look;
mod graph;
mod kept;
mod keys;
mod links;
mod looks;
#[cfg(target_os = "linux")]
mod lost;
mod outside;
mod search_path;
mod told;
mod top;
mod window;

use crate::common::{Sample, commit, document, git, guard_off, stdout};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// Each tool logs a check in `.git`, fails while `.git/fail` is there, which no key holds, and
/// names the file in `.git/read` as one more that it read.
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
files() {
  printf '%s\n' "$PWD/a.ts"
  if [ -e ../.git/read ]; then cat ../.git/read; fi
}
case "$*" in *--listFilesOnly*) files; exit 0 ;; esac
echo check >> ../.git/ts.calls
sh ../.git/during 2>/dev/null
if [ -e ../.git/fail ]; then echo 'a.ts(1,1): error TS2322: wrong type'; files; exit 1; fi
files
"#;

const MYPY: &str = r#"
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
echo check >> ../.git/py.calls
sh ../.git/during 2>/dev/null
echo "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)" >&2
if [ -e ../.git/python ]; then echo "LOG:  Configured Executable: $(cat ../.git/python)" >&2; fi
modules=1
messages=0
if [ -e ../.git/read ]; then echo "LOG:  Parsing $(cat ../.git/read) (dep)" >&2; modules=2; fi
if [ -e ../.git/note ]; then
  messages=1
  echo '{"file":"a.py","line":1,"column":0,"message":"see this","hint":null,"code":null,"severity":"note"}'
fi
exit=0
if [ -e ../.git/fail ]; then
  exit=1
  messages=1
  echo '{"file":"a.py","line":1,"column":0,"message":"wrong type","hint":null,"code":"assignment","severity":"error"}'
fi
echo "LOG:  Build finished in 0.001 seconds with $modules modules, and $messages errors" >&2
exit $exit
"#;

const TY: &str = r#"
if [ "$1" = "--version" ]; then echo 'ty 1.0.0'; exit 0; fi
echo check >> ../.git/ty.calls
sh ../.git/during 2>/dev/null
log() { printf '2026-01-01 12:00:00.000 %s\n' "$*" >&2; }
if [ -e ../.git/read ]; then log "DEBUG Adding new file root '$(cat ../.git/read)' of kind SearchPath"; fi
log 'INFO Indexed 1 file(s) in 0.001s'
log "DEBUG Checking file '$PWD/b.py'"
log 'DEBUG Checking all files took 0.001s'
printf '{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"ty"}},"results":[]}]}\n'
"#;

const UNITS: [(&str, &str); 3] = [
    (
        "ts",
        "runner = 'tsc'\nroot = 'web'\nexecutable = './tsc'\nversion = '7.0.2'\n\
         project-file = 'tsconfig.json'\nreads = ['web/**']\n",
    ),
    (
        "py",
        "runner = 'mypy'\nroot = 'app'\npaths = ['a.py']\nexecutable = './mypy'\nversion = '2.4.1'\n\
         reads = ['app/a.py']\n",
    ),
    (
        "ty",
        "runner = 'ty'\nroot = 'app'\npaths = ['b.py']\nexecutable = './ty'\nversion = '1.0.0'\n\
         reads = ['app/b.py']\n",
    ),
];

struct Project {
    sample: Sample,
    /// Variables that each command gets.
    env: Vec<(&'static str, PathBuf)>,
}

impl Project {
    fn new() -> Self {
        let sample = Sample::new();
        let unit = |(name, text): &(&str, &str)| {
            format!("[target.{name}]\nrung = 'typecheck'\nlauncher = ['sh']\n{text}")
        };
        let units: String = UNITS.iter().map(unit).collect();
        let config = format!(
            "[gate]\nwithout = ['lint']\n{units}[boundary.lane-tests]\npaths = ['notes.md']\ninclude = ['notes.md']\n[target.tests]\nrunner = 'command'\ncommand = ['true']\nboundary = 'lane-tests'\n"
        );
        let project = Self {
            sample,
            env: Vec::new(),
        };
        for (file, text) in [
            ("fastgate.toml", crate::common::bounded(&config).as_str()),
            ("web/tsc", TSC),
            ("web/tsconfig.json", "{}\n"),
            ("web/a.ts", "export {}\n"),
            ("app/mypy", MYPY),
            ("app/ty", TY),
            ("app/a.py", "a = 1\n"),
            ("app/b.py", "b = 1\n"),
            ("src/lib.rs", "// one\n"),
            ("notes.md", "one\n"),
            (".gitignore", "node_modules/\n.venv/\nout/\n"),
        ] {
            project.write(file, text);
        }
        commit(project.root(), "three typecheckers");
        // Only a change gives a unit work.
        project.write("web/a.ts", "export const a = 1\n");
        project.write("app/a.py", "a = 2\n");
        project.write("app/b.py", "b = 2\n");
        project
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    fn write(&self, file: &str, text: &str) {
        crate::common::write(self.root(), file, text);
    }

    /// Commit just the ignore contract, leaving the edited check inputs dirty.
    fn exclude_generated(&self) {
        self.write(".fastignore", "gen\n");
        crate::common::git(self.root(), &["add", ".fastignore"]);
        crate::common::git(
            self.root(),
            &[
                "commit",
                "-qm",
                "exclude generated files",
                "--",
                ".fastignore",
            ],
        );
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut command = self.sample.kept_command();
        for (name, value) in &self.env {
            command.env(name, value);
        }
        command.args(args).output().expect("the binary runs")
    }

    fn check(&self, unit: &str) -> (Value, i32) {
        document(&self.run(&["typecheck", unit, "--json"]))
    }

    /// Another worktree of the last commit at `place`. `.git` is a file there, so no tool logs.
    fn worktree(&self, place: &Path) {
        let words = ["worktree", "add", "-q", "--detach", place.to_str().unwrap()];
        git(self.root(), &words);
        for tool in ["web/tsc", "app/mypy", "app/ty"] {
            let text = fs::read_to_string(place.join(tool)).unwrap();
            let text = text.replace("echo check >> ../.git/", ": ");
            fs::write(place.join(tool), text).unwrap();
        }
    }

    /// Whether the last pass answers `unit` in the worktree at `place`.
    #[track_caller]
    fn answered_in(&self, place: &Path, unit: &str) -> bool {
        let mut command = self.sample.kept_command();
        command.args(["typecheck", unit, "--changed", "HEAD~1", "--json"]);
        let (doc, exit) = document(&command.current_dir(place).output().unwrap());
        assert_eq!(exit, 0, "{doc}");
        !doc["units"][0]["reused"].is_null()
    }

    /// How often the tool of `unit` has checked.
    fn checks(&self, unit: &str) -> usize {
        let calls = self.root().join(format!(".git/{unit}.calls"));
        fs::read_to_string(calls).map_or(0, |calls| calls.lines().count())
    }

    /// A green check whose tool ran, or did not when its last pass answered.
    #[track_caller]
    fn green(&self, unit: &str, ran: bool, why: &str) -> Value {
        let before = self.checks(unit);
        let (doc, exit) = self.check(unit);
        let (row, said) = (&doc["units"][0], &doc["diagnostics"]);
        let shown = format!("{unit}, {why}: {row} {said}");
        assert_eq!(exit, 0, "{shown}");
        let started = self.checks(unit) - before;
        assert_eq!(started, usize::from(ran), "{shown}");
        assert_eq!(row["reused"].is_null(), ran, "{shown}");
        doc
    }

    #[track_caller]
    fn fresh(&self, unit: &str, why: &str) -> Value {
        self.green(unit, true, why)
    }

    #[track_caller]
    fn reused(&self, unit: &str, why: &str) -> Value {
        self.green(unit, false, why)
    }

    /// One green check of all units, in which the tools of `ran` start and passes answer the others.
    #[track_caller]
    fn all(&self, ran: &[&str], why: &str) -> Value {
        let before = ALL.map(|unit| self.checks(unit));
        let (doc, exit) = document(&self.run(&["typecheck", "--json"]));
        assert_eq!(exit, 0, "{why}: {doc}");
        for (unit, before) in ALL.into_iter().zip(before) {
            let fresh = ran.contains(&unit);
            let shown = format!("{unit}, {why}: {} {}", row(&doc, unit), doc["diagnostics"]);
            let started = self.checks(unit) - before;
            assert_eq!(started, usize::from(fresh), "{shown}");
            assert_eq!(row(&doc, unit)["reused"].is_null(), fresh, "{shown}");
        }
        doc
    }

    /// A fresh check whose pass answers the next one.
    #[track_caller]
    fn settled(&self, unit: &str, why: &str) {
        self.fresh(unit, why);
        self.reused(unit, why);
    }
}

const ALL: [&str; 3] = ["ts", "py", "ty"];

/// What `doc` says of `unit`.
fn row<'a>(doc: &'a Value, unit: &str) -> &'a Value {
    let rows = doc["units"].as_array().expect("units");
    let row = rows.iter().find(|row| row["name"] == unit);
    row.unwrap_or_else(|| panic!("no unit {unit}: {doc}"))
}

#[test]
fn an_unchanged_check_is_answered_by_its_last_pass_and_says_so() {
    let project = Project::new();
    let first = project.all(&ALL, "the first check");
    let second = project.all(&[], "nothing changed");
    crate::common::conforms(&project.sample, &["typecheck"], &second);
    for unit in ALL {
        let (was, now) = (row(&first, unit), row(&second, unit));
        assert!(now["reused"]["origin"].is_string(), "{second}");
        for key in ["status", "version", "files", "checked", "findings"] {
            assert_eq!(was[key], now[key], "{key}: {second}");
        }
        assert_eq!(now["cache"]["state"], "reused", "{second}");
    }
    let text = stdout(&project.run(&["typecheck"]));
    assert_eq!(text.matches("reused from ").count(), ALL.len(), "{text}");
}

#[test]
fn a_switch_that_turns_reuse_off_runs_the_tool() {
    let project = Project::new();
    project.settled("ts", "reuse is on");
    let config = crate::common::project_text(project.root().join("fastgate.toml")).unwrap();
    project.write(
        "fastgate.toml",
        &crate::common::bounded(format!("[cache]\nreuse = false\n{config}")),
    );
    for _ in 0..2 {
        project.fresh("ts", "`[cache] reuse = false`");
    }
    // A unit's `declared` promises nothing about what its tool opens.
    let declared = config.replace(
        "runner = 'tsc'\n",
        "runner = 'tsc'\ncache-inputs = 'declared'\n",
    );
    project.write(
        "fastgate.toml",
        &crate::common::bounded(declared.replace("reads = ['web/**']", "reads = ['web/tsc']")),
    );
    project.write("web/tsc", &format!("{TSC}\n"));
    project.settled("ts", "`cache-inputs = \"declared\"`");
    project.write("web/a.ts", "export const a = 2\n");
    project.settled("ts", "a file that the unit does not name");
    let never = config.replace(
        "runner = 'tsc'\n",
        "runner = 'tsc'\ncache-inputs = 'never'\n",
    );
    project.write("fastgate.toml", &crate::common::bounded(never));
    for _ in 0..2 {
        project.fresh("ts", "`cache-inputs = \"never\"`");
    }
}

/// Every command here ends with an error, because its files moved. What counts is the next one.
#[test]
fn a_file_that_moved_while_the_tool_ran_leaves_no_pass() {
    let project = Project::new();
    let moving = |unit: &str, during: &str| {
        project.write(".git/during", during);
        let (doc, exit) = project.check(unit);
        assert_eq!(exit, 3, "{doc}");
        project.write(".git/during", "true\n");
    };
    moving("ts", "echo '// two' >> ../web/a.ts\n");
    project.write("web/a.ts", "export const a = 1\n");
    project.fresh("ts", "its source was another one");
    project.write("web/a.ts", "export const a = 2\n");
    moving("ts", "echo > ../new.ts\n");
    fs::remove_file(project.root().join("new.ts")).unwrap();
    project.fresh("ts", "a name was there");
    // The check itself watches no installed package. Only the key holds them.
    let lock = "node_modules/.package-lock.json";
    project.write(lock, "{}\n");
    moving("ts", &format!("echo '{{ }}' > ../{lock}\n"));
    project.write(lock, "{}\n");
    project.fresh("ts", "the packages were other ones");
}

#[test]
fn a_check_that_found_anything_leaves_no_pass() {
    let project = Project::new();
    project.write(".git/note", "");
    for _ in 0..2 {
        let doc = project.fresh("py", "a person reads the note again");
        assert_eq!(doc["units"][0]["findings"][0]["level"], "note", "{doc}");
    }
    project.write(".git/fail", "");
    for _ in 0..2 {
        let before = project.checks("ts");
        let (doc, exit) = project.check("ts");
        assert_eq!((exit, project.checks("ts")), (1, before + 1), "{doc}");
    }
}

/// The key cannot hold `.git/fail`, so a pass is there when the fresh check fails. ty finds nothing,
/// so its own pass stays.
#[test]
fn no_cache_runs_each_unit_fresh_and_a_finding_takes_its_pass() {
    let project = Project::new();
    let no_cache = || {
        let before = ALL.map(|unit| project.checks(unit));
        let (doc, exit) = document(&project.run(&["typecheck", "--no-cache", "--json"]));
        let ran = ALL.map(|unit| project.checks(unit));
        assert_eq!(ran, before.map(|checks| checks + 1), "{doc}");
        for unit in ALL {
            assert!(row(&doc, unit)["reused"].is_null(), "{doc}");
        }
        exit
    };
    project.all(&ALL, "the first check");
    assert_eq!(no_cache(), 0);
    project.all(&[], "a clean fresh check says nothing against the pass");
    let config = crate::common::project_text(project.root().join("fastgate.toml")).unwrap();
    for cached in ["# two\n", "[python.typecheck.mypy]\nincremental = true\n"] {
        project.write(
            "fastgate.toml",
            &crate::common::bounded(format!("{config}{cached}")),
        );
        project.all(&ALL, "this config");
        project.all(&[], "this config");
        project.write(".git/fail", "");
        assert_eq!(no_cache(), 1);
        fs::remove_file(project.root().join(".git/fail")).unwrap();
        project.all(&["ts", "py"], "their passes are gone");
        project.all(&[], "their new passes");
    }
}

/// The key cannot hold `.git/fail`, so the pass is wrong, and only a sample can find that out.
#[test]
fn a_pass_drawn_for_a_sample_runs_fresh_and_a_wrong_one_is_deleted() {
    let mut project = Project::new();
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    project.env.push(("FG_TEST_DRAW_SAMPLES", draw.clone()));
    project.settled("ts", "no sample is drawn");
    fs::write(&draw, "").unwrap();
    let doc = project.fresh("ts", "a sample is drawn");
    assert_eq!(doc["units"][0]["cache"]["state"], "sampled", "{doc}");
    project.write(".git/fail", "");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 1, "{doc}");
    let said = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let mut said = said.filter(|said| said["code"] == "FG6037");
    let cause = said.next().and_then(|said| said["cause"].as_str());
    assert!(
        cause.is_some_and(|cause| cause.contains("`ts` ran fresh")),
        "{doc}"
    );
    fs::remove_file(&draw).unwrap();
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 1, "the pass is gone: {doc}");
}

#[test]
fn a_gate_answers_its_typecheck_and_covers_the_changed_files_with_it() {
    if guard_off() {
        return;
    }
    let project = Project::new();
    let gate = |args: &[&str]| {
        let out = project.run(&[&["gate", "--changed"], args].concat());
        (stdout(&out), out.status.code())
    };
    let (text, exit) = gate(&[]);
    assert_eq!(exit, Some(0), "{text}");
    let ran = ALL.map(|unit| project.checks(unit));
    let (text, exit) = gate(&[]);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(ALL.map(|unit| project.checks(unit)), ran, "{text}");
    for part in ["ts reused from ", "reused from the last pass, nothing ran"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let (text, exit) = gate(&["--no-cache"]);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        ALL.map(|unit| project.checks(unit)),
        ran.map(|n| n + 1),
        "{text}"
    );
}
