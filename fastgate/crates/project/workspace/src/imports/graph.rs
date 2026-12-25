//! The graph of one scan and what each test reaches in it.

mod outward;

pub(super) use outward::module;

use super::Paths;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fmt;
use std::sync::OnceLock;

/// Why one file leads to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// An import statement or call.
    Import,
    /// A text that names the file, a folder above it, or its module.
    Names,
    /// Python runs a package's `__init__.py` before anything in it.
    Package,
    /// pytest loads each `conftest.py` above a test.
    Conftest,
    /// The test tool loads it for every test below it, such as a config or setup file.
    Setup,
    /// A test starts a program, which can be any code of its package and of what that depends on.
    Starts,
    /// The package's entry is a build output, so the code behind it counts.
    Builds,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Import => "imports",
            Self::Names => "names",
            Self::Package => "is in the package of",
            Self::Conftest => "runs under",
            Self::Setup => "is set up by",
            Self::Starts => "starts a program, so it can run",
            Self::Builds => "loads a build of",
        })
    }
}

/// One step of the way from a test to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: String,
    /// The line that says so, or 0 when a rule does.
    pub line: usize,
    pub why: Why,
    pub to: String,
}

#[derive(Clone, Copy)]
struct Edge {
    to: usize,
    line: usize,
    why: Why,
}

/// A place whose files nobody can name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wide {
    pub file: String,
    pub line: usize,
    pub why: &'static str,
}

/// Nodes are the files by number, and after them the groups of files that a rule joins.
pub(crate) struct Graph {
    edges: Vec<Vec<Edge>>,
    known: HashSet<(usize, usize)>,
    wide: BTreeMap<usize, (usize, &'static str)>,
    /// The build output that stands behind a group.
    built: BTreeMap<usize, String>,
    groups: Vec<String>,
}

impl Graph {
    pub(super) fn new(nodes: usize) -> Self {
        Self {
            edges: vec![Vec::new(); nodes],
            known: HashSet::new(),
            wide: BTreeMap::new(),
            built: BTreeMap::new(),
            groups: Vec::new(),
        }
    }

    pub(super) fn edge(&mut self, from: usize, to: usize, line: usize, why: Why) {
        if from != to && self.known.insert((from, to)) {
            self.edges[from].push(Edge { to, line, why });
        }
    }

    /// Where the edges of `node` lead.
    pub(super) fn after(&self, node: usize) -> Vec<usize> {
        self.edges[node].iter().map(|edge| edge.to).collect()
    }

    pub(super) fn widen(&mut self, node: usize, line: usize, why: &'static str) {
        self.wide.entry(node).or_insert((line, why));
    }

    pub(super) fn build(&mut self, node: usize, output: String) {
        self.built.insert(node, output);
    }

    /// A node for a group of files, which a person sees as `name`.
    pub(super) fn group(&mut self, name: String) -> usize {
        self.groups.push(name);
        self.edges.push(Vec::new());
        self.edges.len() - 1
    }

    /// Every node that `starts` lead to, each with the edge it was first found by.
    fn walk(&self, starts: &[usize]) -> Vec<Option<(usize, Edge)>> {
        let mut found: Vec<Option<(usize, Edge)>> = vec![None; self.edges.len()];
        let mut next: VecDeque<usize> = starts.iter().copied().collect();
        for &at in starts {
            found[at] = Some((
                at,
                Edge {
                    to: at,
                    line: 0,
                    why: Why::Import,
                },
            ));
        }
        while let Some(from) = next.pop_front() {
            for edge in &self.edges[from] {
                if found[edge.to].is_none() {
                    found[edge.to] = Some((from, *edge));
                    next.push_back(edge.to);
                }
            }
        }
        found
    }

    /// The fewest steps from each node to one of `ends`, with 0 for an end itself, or nothing
    /// when no edge leads from it to any of them. One walk that follows the edges backwards from
    /// all the ends at once finds them for every node.
    fn steps_to(&self, ends: &[usize]) -> Vec<Option<usize>> {
        let mut into: Vec<Vec<usize>> = vec![Vec::new(); self.edges.len()];
        for (from, edges) in self.edges.iter().enumerate() {
            for edge in edges {
                into[edge.to].push(from);
            }
        }
        let mut steps: Vec<Option<usize>> = vec![None; self.edges.len()];
        let mut next: VecDeque<(usize, usize)> = ends.iter().map(|&end| (end, 0)).collect();
        for &end in ends {
            steps[end] = Some(0);
        }
        while let Some((to, far)) = next.pop_front() {
            for &from in &into[to] {
                if steps[from].is_none() {
                    steps[from] = Some(far + 1);
                    next.push_back((from, far + 1));
                }
            }
        }
        steps
    }
}

/// Hands `scan` each node that `starts` lead to, once. It adds the edges of the node and gives where
/// these lead, so nobody looks at a file that no test reaches.
pub(super) fn follow(starts: Vec<usize>, mut scan: impl FnMut(usize) -> Vec<usize>) {
    let (mut next, mut seen) = (starts, HashSet::new());
    while let Some(at) = next.pop() {
        if seen.insert(at) {
            next.extend(scan(at));
        }
    }
}

/// What each test file reaches.
pub struct Reach {
    paths: Paths,
    graph: Graph,
    code: Vec<bool>,
    tests: BTreeMap<String, Starts>,
    always: Starts,
}

/// Ordering needs only the starting nodes. Walk forward only for a test whose inputs are read.
struct Starts {
    start: Vec<usize>,
    unknown: Option<Wide>,
    reached: OnceLock<Reached>,
}

impl Starts {
    fn new<'a>(paths: &Paths, names: impl Iterator<Item = &'a String>) -> Self {
        let mut unknown = None;
        let mut start = Vec::new();
        for path in names {
            if let Some(at) = paths.at(path) {
                start.push(at);
            } else if unknown.is_none() {
                unknown = Some(Wide {
                    file: path.clone(),
                    line: 0,
                    why: "the file is not known",
                });
            }
        }
        Self {
            start,
            unknown,
            reached: OnceLock::new(),
        }
    }
}

struct Reached {
    /// One bit per file.
    files: Vec<u64>,
    wide: Option<Wide>,
    built: Vec<String>,
}

impl Reach {
    /// What `always` reaches, and what each test reaches from itself and every file of `always`.
    pub(super) fn new(
        always: &BTreeSet<String>,
        tests: &BTreeSet<String>,
        paths: Paths,
        graph: Graph,
        code: Vec<bool>,
    ) -> Self {
        let roots = |test: &String| {
            let names = std::iter::once(test).chain(always);
            (test.clone(), Starts::new(&paths, names))
        };
        Self {
            always: Starts::new(&paths, always.iter()),
            tests: tests.iter().map(roots).collect(),
            paths,
            graph,
            code,
        }
    }

    fn reached<'a>(&self, starts: &'a Starts) -> &'a Reached {
        starts.reached.get_or_init(|| self.walk(starts))
    }

    fn walk(&self, starts: &Starts) -> Reached {
        let found = self.graph.walk(&starts.start);
        let hit = |node: &usize| found[*node].is_some();
        let mut wide = self.graph.wide.iter().filter(|(node, _)| hit(node));
        let wide = wide.next().map(|(node, (line, why))| Wide {
            file: self.paths.names[*node].clone(),
            line: *line,
            why,
        });
        let wide = starts.unknown.clone().or(wide);
        let mut files = vec![0; self.code.len().div_ceil(64)];
        for at in (0..self.code.len()).filter(|at| self.code[*at] && hit(at)) {
            files[at / 64] |= 1 << (at % 64);
        }
        let built = self
            .graph
            .built
            .iter()
            .filter(|(node, _)| hit(node))
            .map(|(_, out)| out.clone());
        Reached {
            files,
            wide,
            built: built.collect(),
        }
    }

    /// The code files that a change to which must run the test again. A test that no scan knows,
    /// or that is wide, gets all of them.
    pub fn files(&self, test: &str) -> impl Iterator<Item = &str> {
        let reached = self.tests.get(test).map(|starts| self.reached(starts));
        let bits = reached
            .filter(|reached| reached.wide.is_none())
            .map(|reached| &reached.files);
        self.among(bits)
    }

    /// The files that every test loads. They belong to all tests, also when one test names them.
    pub fn everywhere(&self) -> impl Iterator<Item = &str> {
        let all = self.reached(&self.always);
        self.among((all.wide.is_none()).then_some(&all.files))
    }

    fn among<'a>(&'a self, bits: Option<&'a Vec<u64>>) -> impl Iterator<Item = &'a str> {
        let taken = move |at: usize| {
            bits.as_ref()
                .is_none_or(|bits| bits[at / 64] >> (at % 64) & 1 == 1)
        };
        let code = self
            .code
            .iter()
            .enumerate()
            .filter(move |(at, code)| **code && taken(*at));
        code.map(|(at, _)| self.paths.names[at].as_str())
    }

    /// Why the test reaches everything, when it does.
    pub fn wide(&self, test: &str) -> Option<&Wide> {
        self.reached(self.tests.get(test)?).wide.as_ref()
    }

    /// Build outputs the test loads. Git ignores them, so their content joins the test's key.
    pub fn built(&self, test: &str) -> &[String] {
        self.tests
            .get(test)
            .map_or(&[], |starts| &self.reached(starts).built)
    }

    /// A shortest way from a test to a file, for the person who asks why the test ran.
    pub fn chain(&self, test: &str, file: &str) -> Option<Vec<Step>> {
        let found = self.graph.walk(&self.tests.get(test)?.start);
        let files = self.paths.names.len();
        let name = |node: usize| match node.checked_sub(files) {
            Some(group) => self.graph.groups[group].clone(),
            None => self.paths.names[node].clone(),
        };
        let back = back(&found, self.paths.at(file)?)?;
        let steps = back.into_iter().rev().map(|(from, edge)| Step {
            from: name(from),
            line: edge.line,
            why: edge.why,
            to: name(edge.to),
        });
        Some(steps.collect())
    }

    /// The fewest steps from each test the scan knows to one of `changed` along the ways it knows,
    /// from the test or a file that every test loads, with 0 for a changed test. A test that no
    /// known way leads from to any of them is left out. One walk back from the changed files
    /// answers every test.
    pub fn steps(&self, changed: &[&str]) -> BTreeMap<String, usize> {
        let known = |file: &&str| self.paths.at(file);
        let ends: Vec<usize> = changed.iter().filter_map(known).collect();
        let far = self.graph.steps_to(&ends);
        let fewest = |roots: &Starts| roots.start.iter().filter_map(|at| far[*at]).min();
        let tests = self.tests.iter();
        let tests = tests.filter_map(|(test, reached)| Some((test.clone(), fewest(reached)?)));
        tests.collect()
    }
}

/// The edges of the way a walk found to `at`, from `at` back to where the walk began, or nothing
/// when the walk did not reach it.
fn back(found: &[Option<(usize, Edge)>], mut at: usize) -> Option<Vec<(usize, Edge)>> {
    let mut edges = Vec::new();
    while let Some((from, edge)) = found[at].filter(|(from, _)| *from != at) {
        edges.push((from, edge));
        at = from;
    }
    found[at].map(|_| edges)
}

#[test]
fn ordering_never_builds_a_file_set_for_each_test() {
    let mut sources = super::Sources::default();
    for test in ["a.py", "b.py"] {
        sources.tests.insert(test.into());
        sources.files.insert(test.into(), Some(b""));
    }
    let reach = super::python::scan(&sources);
    assert_eq!(reach.steps(&["b.py"])["b.py"], 0);
    assert!(
        reach
            .tests
            .values()
            .all(|test| test.reached.get().is_none())
    );
    assert!(reach.files("a.py").any(|path| path == "a.py"));
    assert!(reach.tests["a.py"].reached.get().is_some());
    assert!(reach.tests["b.py"].reached.get().is_none());
}
