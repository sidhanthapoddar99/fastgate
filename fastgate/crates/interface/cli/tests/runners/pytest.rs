//! Real pytest suites through the guarded CLI. `FG_PYTEST_PYTHON` names a Python with pytest and
//! pytest-xdist, because fastgate installs neither.

use crate::common::{Sample, code, git, stdout, write};
use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

mod early;
mod groups;
mod measured;
mod near;
mod order;
mod over;
mod reuse;
mod settings;
mod skips;
mod stop;
mod width;

const NEEDS: &str = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist";

/// A group that may use three processes.
const THREE: &str = "cpu=3";

/// A committed project with the check `py.unit`, and the Python environment that is active in its
/// runs, if there is one.
struct Suite(Sample, Option<PathBuf>);

/// One run: its report, its exit and the target's log.
struct Ran {
    doc: Value,
    exit: i32,
    log: String,
}

/// How long a case may take in a suite that names no other limit.
const LIMIT: &str = "case-limit: 5s";

/// The boundary `py` over the whole project, with these keys on a line of it, and its one group
/// with those `of_the_group`.
fn boundary(keys: &str, of_the_group: &str) -> String {
    format!(
        "language: python\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n{keys}\n\
         test: {{ unit: {{ {of_the_group} }} }}\n"
    )
}

/// The environment that holds the Python of `FG_PYTEST_PYTHON`.
fn environment() -> PathBuf {
    let python = PathBuf::from(std::env::var("FG_PYTEST_PYTHON").expect(NEEDS));
    let environment = python.ancestors().nth(2);
    environment.expect("an environment").to_owned()
}

impl Suite {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with("", files)
    }

    /// `keys` are more keys of the group, such as `split: false`.
    fn with(keys: &str, files: &[(&str, &str)]) -> Self {
        let mut suite = Self::of(("", &boundary(LIMIT, keys)), files);
        suite.0.machine(THREE);
        suite.1 = Some(environment());
        suite
    }

    /// A group with no key of its own and no active environment, so fastgate looks for the Python.
    fn plain(files: &[(&str, &str)]) -> Self {
        Self::of(("", &boundary("", "")), files)
    }

    /// `config` is the text of the project's file and of the boundary `py`.
    fn of(config: (&str, &str), files: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().expect("a home on disk");
        let suite = Self(Sample::with_home(home), None);
        suite.config(config);
        suite.write(".gitignore", "__pycache__/\n");
        for (name, text) in files {
            suite.write(name, text);
        }
        git(suite.0.dir.path(), &["add", "."]);
        git(suite.0.dir.path(), &["commit", "-qm", "a suite"]);
        suite
    }

    /// Writes the project's file and the boundary `py` again.
    fn config(&self, (project, boundary): (&str, &str)) {
        self.0
            .config(&[("fastgate.yaml", project), ("boundaries/py.yaml", boundary)]);
    }

    fn write(&self, name: &str, text: &str) {
        write(self.0.dir.path(), name, text);
    }

    fn run(&self, args: &[&str]) -> Ran {
        self.run_in(self.0.dir.path(), args)
    }

    /// A run in another worktree, with the same home.
    fn run_in(&self, root: &Path, args: &[&str]) -> Ran {
        self.start(root, &[&["--no-fail-fast"], args].concat())
    }

    /// A run that may end at its first failure, as it does unless told otherwise.
    fn quick(&self, args: &[&str]) -> Ran {
        self.start(self.0.dir.path(), args)
    }

    /// A run of the checks that the changes since `base` reach.
    fn changed(&self, base: &str) -> Ran {
        let words = [
            "run",
            "--only",
            "tests",
            "--json",
            "--no-fail-fast",
            "--changed",
            base,
        ];
        self.launch(self.0.dir.path(), &words)
    }

    fn start(&self, root: &Path, args: &[&str]) -> Ran {
        self.launch(root, &[&["run", "py.unit", "--json"], args].concat())
    }

    fn launch(&self, root: &Path, words: &[&str]) -> Ran {
        self.launch_with(root, words, &[])
    }

    /// A run with `env` over the variables fastgate is started with.
    fn launch_with(&self, root: &Path, words: &[&str], env: &[(&str, &Path)]) -> Ran {
        let mut fastgate = self.0.kept_command();
        let fastgate = fastgate.current_dir(root).args(words);
        fastgate.envs(self.1.as_deref().map(|env| ("VIRTUAL_ENV", env)));
        fastgate.envs(env.iter().copied());
        let out = fastgate.output().expect("fastgate");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
            panic!(
                "{why}: {} {}",
                stdout(&out),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        let log = doc["targets"][0]["log"].as_str().map(PathBuf::from);
        Ran {
            exit: code(&out),
            log: log
                .and_then(|path| fs::read_to_string(path).ok())
                .unwrap_or_default(),
            doc,
        }
    }

    /// The home of its runs, and its project there.
    fn kept(&self) -> (Home, ProjectId) {
        let located = Located {
            path: self.0.home.path().join("fastgate"),
            source: Source::Variable,
        };
        let home = Home::open(&located).expect("home");
        let git = self
            .0
            .dir
            .path()
            .join(".git")
            .canonicalize()
            .expect("a repo");
        (home, ProjectId::from_git_common_dir(&git))
    }

    /// What the target's runs have taught fastgate.
    fn records(&self) -> Value {
        let (home, project) = self.kept();
        let (folder, _) = home
            .cache_dir(CacheShare::Pytest, &project)
            .expect("records");
        serde_json::from_slice(&fs::read(folder.join("py.unit.json")).expect("a record"))
            .expect("JSON")
    }
}

impl Ran {
    #[track_caller]
    fn is(&self, exit: i32, processes: usize) -> &Self {
        assert_eq!(self.exit, exit, "{:#}\n{}", self.doc, self.log);
        let told = format!("in {processes} pytest processes");
        assert!(self.log.contains(&told), "{told}\n{}", self.log);
        self
    }

    /// How many cases passed, and which failed.
    #[track_caller]
    fn cases(&self, passed: usize, failed: &[&str]) -> &Self {
        assert_eq!(
            self.doc["cases"]["passed"], passed,
            "{:#}\n{}",
            self.doc, self.log
        );
        let rows = self.doc["failures"].as_array().expect("failures");
        let mut names: Vec<_> = rows
            .iter()
            .map(|row| row["case"].as_str().expect("an ID"))
            .collect();
        names.sort_unstable();
        assert_eq!(names, failed, "{}", self.log);
        self
    }

    #[track_caller]
    fn says(&self, text: &str) -> &Self {
        assert!(
            self.doc.to_string().contains(text),
            "{text}\n{:#}",
            self.doc
        );
        self
    }
}

/// Filler that makes a first run take a file for `seconds` of work.
fn heavy(seconds: usize, code: &str) -> String {
    format!(
        "{code}\n{}",
        format!("#{}\n", "x".repeat(98)).repeat(1000 * seconds)
    )
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_file_that_does_not_load_says_why_and_where() {
    let suite = Suite::new(&[
        ("shop.py", "def total():\n    return (1\n"),
        ("tests/test_a.py", "from shop import total\n"),
        ("tests/test_b.py", "import os\nfrom os import nothing\n"),
        ("tests/test_c.py", "def test_c():\n    assert 1 == 2\n"),
    ]);
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 1, "{:#}", ran.doc);
    let told = |file: &str| {
        let rows = ran.doc["failures"].as_array().expect("failures");
        let row = rows
            .iter()
            .find(|row| row["case"].to_string().contains(file));
        let row = row.unwrap_or_else(|| panic!("no {file}: {:#}", ran.doc));
        let text = |value: &Value| value.as_str().expect("text").to_owned();
        (text(&row["cause"][0]), text(&row["location"]))
    };
    for (file, cause, place) in [
        ("test_a", "SyntaxError: ", "shop.py:2"),
        (
            "test_b",
            "ImportError: cannot import name 'nothing'",
            "tests/test_b.py:2",
        ),
        ("test_c", "assert 1 == 2", "tests/test_c.py:2"),
    ] {
        let (said, at) = told(file);
        assert!(said.starts_with(cause), "{file}: {said}");
        assert_eq!(at, place, "{file}: {said}");
    }
}

/// No row of a case holds the wait for what one of several pytest processes left.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_process_that_one_of_several_pytest_processes_left_is_named() {
    // Only pytest holds the other end of its input, so it goes on once pytest has ended, however
    // long that takes. fastgate names what then runs for a second more, and stops it after ten.
    let leaves = "import os\nimport subprocess\n\n\ndef test_a():\n    \
                  ends, _ = os.pipe()\n    quiet = subprocess.DEVNULL\n    \
                  subprocess.Popen(['sh', '-c', 'read ended; exec sleep 4'], stdin=ends, stdout=quiet, stderr=quiet)\n";
    let passes = "def test_b():\n    pass\n";
    let suite = Suite::new(&[
        ("test_a.py", &heavy(3, leaves)),
        ("test_b.py", &heavy(3, passes)),
    ]);
    let ran = suite.run(&[]);
    ran.is(0, 2).cases(2, &[]);
    let left = &ran.doc["targets"][0]["left_running"];
    let sleep = crate::common::program("sleep");
    assert_eq!(left["program"], sleep, "{:#}", ran.doc);
    assert_eq!(left["stopped"], false, "{:#}", ran.doc);
}
