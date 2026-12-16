use super::{chain, reached, tree, wide};
use crate::imports::graph::{Graph, Why};
use crate::imports::python::scan;
use crate::imports::{Paths, Reach, Sources};
use crate::near::{Steps, placed};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What `tests/test_a.py` with this text reaches in a project of a few modules.
#[track_caller]
fn reaches(text: &str, expected: &[&str]) {
    let files = [
        ("app/__init__.py", ""),
        ("app/one.py", ""),
        ("app/two.py", ""),
        ("app/deep/__init__.py", ""),
        ("app/deep/three.py", ""),
        ("other.py", ""),
        ("tests/test_a.py", text),
    ];
    let tree = tree(&files);
    assert_eq!(
        reached(&scan(&tree.sources()), "tests/test_a.py"),
        expected,
        "{text}"
    );
}

#[test]
fn every_form_of_an_import_is_found() {
    let one = ["app/__init__.py", "app/one.py"];
    for text in [
        "import app.one",
        "import os, app.one as one",
        "from app import one",
        "from app import (\n    nothing,  # a word\n    one as first,\n)",
        "from app \\\n    import one",
        "from app import nothing, \\\n    one",
        "from app.one import name",
        "def f():\n    from app.one import name",
        "if TYPE_CHECKING: import app.one",
        "x = 1; import app.one",
        "import app.one.Name",
        "CODE = '''\nimport app.one\n'''",
        "CODE = 'import app.one; app.one.f()'",
        "CODE = \"from app import one\"",
    ] {
        reaches(text, &one);
    }
    reaches(
        "import app.deep.three",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches("import os\nimportant = 1\n# no file here", &[]);
}

#[test]
fn a_text_that_names_a_module_counts() {
    let one = ["app/__init__.py", "app/one.py"];
    reaches("mock.patch('app.one.Name.method')", &one);
    reaches("pytest_plugins = ['app.one']", &one);
    reaches("run(['python', '-m', 'app.one'])", &one);
    reaches("run('python -m app.one --flag')", &one);
    reaches("load('app.one:main')", &one);
    reaches("importlib.import_module('app.one')", &one);
    reaches("f'app.one.{name}'", &one);
    reaches(
        "f'app.deep.th{name}'",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches(
        "'app.deep.th%s' % name",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    // The end of the name is computed, so each module below can be meant.
    let all = [
        "app/__init__.py",
        "app/deep/__init__.py",
        "app/deep/three.py",
        "app/one.py",
        "app/two.py",
    ];
    reaches("f'app.{name}'", &all);
}

#[test]
fn relative_imports_start_at_the_file() {
    let files = [
        ("app/__init__.py", "from . import one"),
        ("app/one.py", "from .deep.three import x"),
        ("app/two.py", ""),
        ("app/deep/__init__.py", ""),
        (
            "app/deep/three.py",
            "from ..two import y\nfrom .. import four",
        ),
        ("app/four.py", ""),
        ("app/five.py", ""),
        ("test_a.py", "import app"),
    ];
    let found = scan(&tree(&files).sources());
    let expected = [
        "app/__init__.py",
        "app/deep/__init__.py",
        "app/deep/three.py",
        "app/four.py",
        "app/one.py",
        "app/two.py",
    ];
    assert_eq!(reached(&found, "test_a.py"), expected);
    let way = [
        "test_a.py:1 imports app/__init__.py",
        "app/__init__.py:1 imports app/one.py",
        "app/one.py:1 imports app/deep/three.py",
        "app/deep/three.py:2 imports app/four.py",
    ];
    assert_eq!(chain(&found, "test_a.py", "app/four.py"), way);
}

#[test]
fn names_that_a_package_lists_are_its_modules() {
    let files = [
        (
            "app/__init__.py",
            "__all__ = ['one']\nLAZY = {'Name': '.two'}",
        ),
        ("app/one.py", ""),
        ("app/two.py", ""),
        ("app/three.py", ""),
        ("test_a.py", "from app import *"),
    ];
    let found = scan(&tree(&files).sources());
    assert_eq!(
        reached(&found, "test_a.py"),
        ["app/__init__.py", "app/one.py", "app/two.py"]
    );
}

#[test]
fn test_code_reaches_the_files_that_its_paths_name() {
    reaches(
        "run('app/deep/three.py')",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches("run('python ./other.py --flag')", &["other.py"]);
    reaches(
        "open(f'app/deep/{name}.py')",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    // The project's own code names many folders and runs none.
    let files = [
        ("app.py", "PATH = 'data'"),
        ("data/x.py", ""),
        ("t/test_b.py", "import app"),
    ];
    assert_eq!(
        reached(&scan(&tree(&files).sources()), "t/test_b.py"),
        ["app.py"]
    );
}

#[test]
fn what_test_code_does_not_name_is_everything() {
    for (line, why) in [
        ("importlib.import_module(name)", "computed"),
        ("import_module('app.' + name)", "computed"),
        ("import_module(f'app.{name}')", "computed"),
        ("from importlib import import_module as load", "computed"),
        ("load = importlib.import_module", "computed"),
        ("list(map(import_module, names))", "computed"),
        ("__import__(name)", "computed"),
        ("runpy.run_path(path)", "computed"),
        ("pytest.importorskip(name)", "computed"),
        ("for path in HERE.rglob('*.py'): ...", "walks"),
        ("os.walk(top)", "walks"),
        ("glob.glob(pattern)", "walks"),
        ("from .nothing import x", "relative"),
    ] {
        let text = format!("import os\n{line}\n");
        let files = [
            ("app.py", ""),
            ("tests/helper.py", text.as_str()),
            ("tests/test_a.py", "import helper"),
        ];
        let found = scan(&tree(&files).sources());
        wide(&found, "tests/test_a.py", ("tests/helper.py", 2), why);
    }
    let files = [("app.py", ""), ("tests/test_a.py", "HERE = __file__")];
    wide(
        &scan(&tree(&files).sources()),
        "tests/test_a.py",
        ("tests/test_a.py", 0),
        "own path",
    );
}

#[test]
fn what_stays_narrow_in_test_code() {
    reaches(
        "from importlib import import_module\nimport_module('other')",
        &["other.py"],
    );
    reaches("ast.walk(tree)", &[]);
    reaches("HERE = Path(__file__) / 'other.py'", &["other.py"]);
}

#[test]
fn a_computed_import_in_the_projects_own_code_is_left_to_the_loaded_modules() {
    let files = [
        (
            "app/__init__.py",
            "def __getattr__(name): return import_module(name)\nos.walk(top)",
        ),
        ("other.py", ""),
        ("tests/test_a.py", "import app"),
    ];
    assert_eq!(
        reached(&scan(&tree(&files).sources()), "tests/test_a.py"),
        ["app/__init__.py"]
    );
}

#[test]
fn the_nearest_of_some_files_is_the_fewest_steps_to_one_of_them() {
    let files = [
        ("app/__init__.py", ""),
        ("app/one.py", "from . import two"),
        ("app/two.py", ""),
        ("app/far.py", ""),
        ("test_a.py", "from app import one"),
        ("test_b.py", ""),
    ];
    let found = scan(&tree(&files).sources());
    let tests: BTreeSet<String> = ["test_a.py", "test_b.py", "test_new.py"]
        .map(str::to_owned)
        .into();
    let near = |changed: &[&str]| {
        let changed: Vec<String> = changed.iter().map(|file| (*file).to_owned()).collect();
        placed(&found, &tests, &changed)
    };
    let test_a = |steps: usize| Steps::from([("test_a.py".to_owned(), steps)]);
    assert_eq!(near(&["test_a.py"]), test_a(0));
    // No known way leads from test_b.py to app/one.py, and no scan knows test_new.py.
    assert_eq!(near(&["app/one.py"]), test_a(1));
    assert_eq!(near(&["app/two.py"]), test_a(2));
    assert_eq!(near(&["app/two.py", "app/one.py"]), test_a(1));
    // No known way and a file that is not there say nothing.
    assert_eq!(near(&["app/far.py"]), Steps::new());
    assert_eq!(near(&["gone.py"]), Steps::new());
}

/// Numbers that look random and are the same on every run.
struct Dice(u64);

impl Dice {
    /// A number below `n`.
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = self.0.wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % n
    }
}

/// A graph drawn by the dice: the files `f00.py` and on, which are the nodes of their numbers, the
/// nodes of groups after them, and the edges that leave each node.
struct Drawn {
    files: Vec<String>,
    edges: Vec<Vec<usize>>,
}

impl Drawn {
    fn new(dice: &mut Dice) -> Self {
        let count = 1 + dice.below(12);
        let files: Vec<String> = (0..count).map(|at| format!("f{at:02}.py")).collect();
        let nodes = count + dice.below(3);
        let mut edges = vec![Vec::new(); nodes];
        for _ in 0..dice.below(3 * nodes) {
            let from = dice.below(nodes);
            edges[from].push(dice.below(nodes));
        }
        // A cycle through three nodes, or a shorter one when they meet.
        let ring = [dice.below(nodes), dice.below(nodes), dice.below(nodes)];
        for (from, to) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            edges[*from].push(*to);
        }
        Self { files, edges }
    }

    /// Some of the files, each one in `one_in`, and sometimes `unknown`, which is no file.
    fn some(&self, dice: &mut Dice, one_in: usize, unknown: &str) -> BTreeSet<String> {
        let chosen = self.files.iter().filter(|_| dice.below(one_in) == 0);
        let mut chosen: BTreeSet<String> = chosen.cloned().collect();
        if dice.below(3) == 0 {
            chosen.insert(unknown.to_owned());
        }
        chosen
    }

    /// What a scan of this graph knows, given these `tests` and `always` files.
    fn reach(&self, tests: &BTreeSet<String>, always: &BTreeSet<String>) -> Reach {
        let empty: &[u8] = b"";
        let file = |name: &String| (name.clone(), Some(empty));
        let sources = Sources {
            files: self.files.iter().map(file).collect(),
            tests: tests.clone(),
            always: always.clone(),
            ..Sources::default()
        };
        let paths = Paths::new(&sources);
        let mut numbered = self.files.iter().enumerate();
        assert!(numbered.all(|(at, file)| paths.at(file) == Some(at)));
        let mut graph = Graph::new(self.files.len());
        for group in self.files.len()..self.edges.len() {
            assert_eq!(graph.group(format!("group {group}")), group);
        }
        for (from, edges) in self.edges.iter().enumerate() {
            for to in edges {
                graph.edge(from, *to, 0, Why::Import);
            }
        }
        let code = vec![true; self.files.len()];
        Reach::new(&sources.always, &sources.tests, paths, graph, code)
    }
}

/// The fewest steps from one of `starts` to one of `ends` along `edges`, by a walk of its own.
fn fewest(edges: &[Vec<usize>], starts: &[usize], ends: &[usize]) -> Option<usize> {
    let mut steps: Vec<Option<usize>> = vec![None; edges.len()];
    let mut next: VecDeque<(usize, usize)> = starts.iter().map(|at| (*at, 0)).collect();
    while let Some((at, far)) = next.pop_front() {
        if steps[at].is_some() {
            continue;
        }
        steps[at] = Some(far);
        next.extend(edges[at].iter().map(|to| (*to, far + 1)));
    }
    ends.iter().filter_map(|end| steps[*end]).min()
}

#[test]
fn one_walk_back_from_the_change_gives_every_test_its_fewest_steps() {
    let mut dice = Dice(7);
    for round in 0..500 {
        let drawn = Drawn::new(&mut dice);
        let tests = drawn.some(&mut dice, 2, "gone.py");
        let always = drawn.some(&mut dice, 6, "own.py");
        let changed = drawn.some(&mut dice, 4, "new.py");
        let at = |file: &String| drawn.files.iter().position(|known| known == file);
        let ends: Vec<usize> = changed.iter().filter_map(at).collect();
        // Each test walks on its own from itself and the files every test loads.
        let walked = |test: &String| {
            let starts = std::iter::once(test).chain(&always);
            let starts: Vec<usize> = starts.filter_map(at).collect();
            Some((test.clone(), fewest(&drawn.edges, &starts, &ends)?))
        };
        let expected: BTreeMap<String, usize> = tests.iter().filter_map(walked).collect();
        let changed: Vec<&str> = changed.iter().map(String::as_str).collect();
        let found = drawn.reach(&tests, &always).steps(&changed);
        let graph = &drawn.edges;
        let given = format!("{graph:?} with {tests:?}, {always:?} and {changed:?}");
        assert_eq!(found, expected, "round {round}: {given}");
    }
}
