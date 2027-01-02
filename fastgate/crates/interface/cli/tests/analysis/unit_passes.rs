//! Typechecks that their last pass answers, with tools that log each check and say what they read
//! the way the pinned versions do.

mod answers;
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

use crate::common::{Sample, commit, document, git};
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

/// The files of the two languages. `run` gives the words that start a tool, such as `sh, ./tsc`, and
/// `python` is the one that checks Python: `mypy` or `ty`.
fn languages(python: &str, run: impl Fn(&str) -> String) -> [(&'static str, String); 2] {
    let tool = |name: &str, version: &str| {
        let run = run(name);
        format!("tools: {{ typecheck: {{ name: {name}, version: {version}, run: [{run}] }} }}\n")
    };
    let version = if python == "ty" { "1.0.0" } else { "2.4.1" };
    [
        ("languages/typescript.yaml", tool("tsc", "7.0.2")),
        ("languages/python.yaml", tool(python, version)),
    ]
}

fn by_sh(tool: &str) -> String {
    format!("sh, ./{tool}")
}

/// A boundary whose one check is its type check, from the folder `root`.
fn boundary(language: &str, root: &str, paths: &str) -> String {
    format!(
        "language: {language}\nroot: {root}\npaths: ['{paths}']\nlint: false\nformat: false\n\
         test: false\n"
    )
}

/// The type checks of a project by the names of their boundaries, which are the words for a
/// command too. A language has one tool, so mypy and ty each have a project.
const ALL: [&str; 2] = ["ts", "py"];

/// What a document calls the check of the boundary `unit`.
fn check_of(unit: &str) -> String {
    format!("{unit}.typecheck")
}

struct Project {
    sample: Sample,
    /// The boundary of the Python code: `py`, which mypy checks, or `ty`.
    python: &'static str,
    /// Variables that each command gets.
    env: Vec<(&'static str, PathBuf)>,
}

impl Project {
    /// A project with the checks of [`ALL`].
    fn new() -> Self {
        Self::of("py", "mypy", "app/a.py")
    }

    /// The same with ty in place of mypy: its checks are `ts` and `ty`.
    fn with_ty() -> Self {
        Self::of("ty", "ty", "app/b.py")
    }

    fn of(python: &'static str, tool: &str, source: &str) -> Self {
        let [typescript, tool] = languages(tool, by_sh);
        let named = format!("boundaries/{python}.yaml");
        let notes = "paths: [notes.md]\ncustom:\n  \
                     tests: { type: test, run: ['true'], reads: [] }\n";
        let sample = Sample::with_config(&[
            ("fastgate.yaml", "gate: { without: [lint] }\n"),
            (typescript.0, &typescript.1),
            (tool.0, &tool.1),
            (
                "boundaries/ts.yaml",
                &boundary("typescript", "web", "web/**"),
            ),
            (&named, &boundary("python", "app", source)),
            ("boundaries/notes.yaml", notes),
        ]);
        let project = Self {
            sample,
            python,
            env: Vec::new(),
        };
        for (file, text) in [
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
        commit(project.root(), "two typecheckers");
        // Only a change gives a unit work.
        project.write("web/a.ts", "export const a = 1\n");
        project.write("app/a.py", "a = 2\n");
        project.write("app/b.py", "b = 2\n");
        project
    }

    fn units(&self) -> [&'static str; 2] {
        ["ts", self.python]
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
        document(&self.run(&["run", unit, "--json"]))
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
        command.args(["run", unit, "--delta", "HEAD~1", "--json"]);
        let (doc, exit) = document(&command.current_dir(place).output().unwrap());
        assert_eq!(exit, 0, "{doc}");
        !doc["targets"][0]["reused"].is_null()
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
        let (row, said) = (&doc["targets"][0], &doc["diagnostics"]);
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
        let before = self.units().map(|unit| self.checks(unit));
        let (doc, exit) =
            document(&self.run(&["run", "--only", "types", "--delta", "HEAD", "--json"]));
        assert_eq!(exit, 0, "{why}: {doc}");
        for (unit, before) in self.units().into_iter().zip(before) {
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

/// What `doc` says of `unit`.
fn row<'a>(doc: &'a Value, unit: &str) -> &'a Value {
    let rows = doc["targets"].as_array().expect("units");
    let row = rows.iter().find(|row| row["name"] == check_of(unit));
    row.unwrap_or_else(|| panic!("no unit {unit}: {doc}"))
}
