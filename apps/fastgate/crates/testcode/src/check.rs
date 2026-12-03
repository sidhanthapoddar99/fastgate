//! One file's tests measured and judged against its policy. Pure: the same file and policy give
//! the same findings.

use crate::allow::Allows;
use crate::complexity::Complexity;
use crate::find::{Test, TestModule, find};
use crate::lang::Lang;
use crate::measure::{Lines, first_code_row};
use crate::policy::{ALLOW, Policy, Rule};
use crate::shared::{self, Share};
use crate::wait::{self, Wait};
use fastgate_findings::{Finding, Fix, Level};
use tree_sitter::Node;

/// One test, measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measured {
    pub name: String,
    /// 1-based.
    pub line: u32,
    pub lines: Lines,
    pub complexity: Complexity,
}

/// What one file holds.
#[derive(Debug, Clone, Default)]
pub struct Checked {
    pub findings: Vec<Finding>,
    pub tests: Vec<Measured>,
    /// Every wait on the real clock in its test code, reported or not.
    pub waits: Vec<Wait>,
    /// Every use of state shared between runs in its test code.
    pub shares: Vec<Share>,
    /// Where the syntax tree first holds an error, 1-based line and column, so a test may be
    /// missed.
    pub broken: Option<(u32, u32)>,
}

/// Measures and judges one file's tests with a valid policy.
pub fn check_file(path: &str, lang: Lang, text: &str, policy: &Policy) -> Result<Checked, String> {
    policy.validate().map_err(|d| d.cause.clone())?;
    let src = text.as_bytes();
    inspect(path, lang, text, |root, tests, modules| {
        let allows = Allows::for_file(root, text);
        let mut out = Checked {
            broken: root.has_error().then(|| first_error(root)),
            ..Checked::default()
        };
        let file = Place {
            path,
            allows: &allows,
            policy,
        };
        for test in tests {
            let measured = measure(test, lang, src);
            file.judge_test(test, &measured, &mut out.findings);
            out.tests.push(measured);
        }
        for part in &parts(lang, path, root, tests, modules) {
            file.judge_part(part, lang, src, &mut out.findings);
        }
        let code = test_code(lang, path, root, tests, modules);
        out.waits = wait::find(lang, src, &code, tests);
        out.shares = shared::find(lang, path, src, &code, tests);
        file.judge_found(&mut out);
        out
    })
}

/// Read each wait on the real clock in a file's test code, including waits made free by a fake clock.
pub fn waits_in_file(path: &str, lang: Lang, text: &str) -> Result<Vec<Wait>, String> {
    inspect(path, lang, text, |root, tests, modules| {
        let code = test_code(lang, path, root, tests, modules);
        wait::find(lang, text.as_bytes(), &code, tests)
    })
}

/// Read each use of state shared between runs in a file's test code.
pub fn shares_in_file(path: &str, lang: Lang, text: &str) -> Result<Vec<Share>, String> {
    inspect(path, lang, text, |root, tests, modules| {
        let code = test_code(lang, path, root, tests, modules);
        shared::find(lang, path, text.as_bytes(), &code, tests)
    })
}

fn inspect<T>(
    path: &str,
    lang: Lang,
    text: &str,
    analyze: impl for<'t> FnOnce(Node<'t>, &[Test<'t>], &[TestModule<'t>]) -> T,
) -> Result<T, String> {
    let tree = lang.parse(text)?;
    let root = tree.root_node();
    within_depth(root)?;
    // A helper the runner does not collect holds no test, whatever its functions are named.
    let (tests, modules) = if lang.may_hold_tests(path) {
        find(lang, &tree, text.as_bytes())
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(analyze(root, &tests, &modules))
}

/// The stretches measured whole: the file, when all of it is tests and it holds one, or each test
/// module.
fn parts<'t>(
    lang: Lang,
    path: &str,
    root: Node<'t>,
    tests: &[Test<'t>],
    modules: &[TestModule<'t>],
) -> Vec<Part<'t>> {
    if lang.whole_file_is_tests(path) {
        return (!tests.is_empty())
            .then(|| Part {
                what: "test file".to_owned(),
                node: root,
                head: 0,
                body: first_code_row(root).unwrap_or(0),
            })
            .into_iter()
            .collect();
    }
    modules
        .iter()
        .map(|m| Part {
            what: format!("test module `{}`", m.name),
            node: m.node,
            head: m.head_row,
            body: m.node.start_position().row,
        })
        .collect()
}

/// The parts of the file that are test code: all of it, or its test modules and the tests
/// outside them.
fn test_code<'t>(
    lang: Lang,
    path: &str,
    root: Node<'t>,
    tests: &[Test<'t>],
    modules: &[TestModule<'t>],
) -> Vec<Node<'t>> {
    if lang.whole_file_is_tests(path) {
        return vec![root];
    }
    let inside =
        |n: Node<'_>, m: Node<'_>| m.start_byte() <= n.start_byte() && n.end_byte() <= m.end_byte();
    // A test module inside another is scanned with the outer one, so nothing is read twice.
    let outer = modules
        .iter()
        .filter(|m| {
            !modules
                .iter()
                .any(|o| o.node != m.node && inside(m.node, o.node))
        })
        .map(|m| m.node);
    let loose = tests
        .iter()
        .filter(|t| !modules.iter().any(|m| inside(t.node, m.node)))
        .map(|t| t.node);
    outer.chain(loose).collect()
}

/// The deepest a syntax tree may nest. The walks over it recurse, so a deeper tree, which no
/// person writes, is refused rather than allowed to exhaust the stack.
const MAX_DEPTH: usize = 1_000;

/// `Err` when the tree nests deeper than [`MAX_DEPTH`], found without recursion.
fn within_depth(root: Node<'_>) -> Result<(), String> {
    let mut cursor = root.walk();
    let mut depth = 0usize;
    loop {
        if depth > MAX_DEPTH {
            let row = cursor.node().start_position().row + 1;
            return Err(format!(
                "its syntax tree nests deeper than {MAX_DEPTH} levels at line {row}, too deep to measure"
            ));
        }
        if cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(());
            }
            depth -= 1;
        }
    }
}

fn measure(test: &Test<'_>, lang: Lang, src: &[u8]) -> Measured {
    Measured {
        name: test.name.clone(),
        line: row(test.node),
        lines: Lines::of(test.node, lang, src),
        complexity: Complexity::of(test.body, lang, src),
    }
}

fn row(node: Node<'_>) -> u32 {
    u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX)
}

/// The place of the first error or missing node, depth first.
fn first_error(node: Node<'_>) -> (u32, u32) {
    if node.is_error() || node.is_missing() {
        let p = node.start_position();
        let at = |n: usize| u32::try_from(n + 1).unwrap_or(u32::MAX);
        return (at(p.row), at(p.column));
    }
    crate::find::children(node)
        .into_iter()
        .find(|c| c.has_error())
        .map_or((row(node), 1), first_error)
}

/// A stretch of test code measured whole: a test file, or a Rust `#[cfg(test)]` module.
struct Part<'t> {
    what: String,
    node: Node<'t>,
    /// The first row, with attributes, and the row its own code starts on.
    head: usize,
    body: usize,
}

struct Place<'a> {
    path: &'a str,
    allows: &'a Allows,
    policy: &'a Policy,
}

impl Place<'_> {
    fn finding(&self, rule: &str, level: Level, at: Node<'_>, message: String) -> Finding {
        let column = u32::try_from(at.start_position().column + 1).unwrap_or(u32::MAX);
        self.finding_at(rule, level, (row(at), column), message)
    }

    fn finding_at(&self, rule: &str, level: Level, at: (u32, u32), message: String) -> Finding {
        let mut f = Finding::new(level, message);
        f.file = Some(self.path.to_owned());
        f.line = Some(at.0);
        f.column = Some(at.1);
        f.rule = Some(rule.to_owned());
        f.fix = Fix::None;
        f
    }

    /// The findings of the waits and shared state found, and of the allow comments.
    fn judge_found(&self, out: &mut Checked) {
        for w in &out.waits {
            self.judge_wait(w, &mut out.findings);
        }
        for s in &out.shares {
            self.judge_share(s, &mut out.findings);
        }
        self.judge_allows(&mut out.findings);
    }

    /// A use of shared state, unless allowed on its line or its test.
    fn judge_share(&self, s: &Share, out: &mut Vec<Finding>) {
        let on_test = s
            .test_rows
            .is_some_and(|(head, body)| self.allows.allows(s.rule, head, body));
        if let Some(level) = self.level(s.rule, s.row, s.row).filter(|_| !on_test) {
            out.push(self.finding_at(s.rule.id(), level, (s.line, s.column), s.message()));
        }
    }

    /// A wait a fake clock does not already make free, unless allowed on its line or its test.
    fn judge_wait(&self, w: &Wait, out: &mut Vec<Finding>) {
        let on_test = w
            .test_rows
            .is_some_and(|(head, body)| self.allows.allows(w.rule, head, body));
        if w.faked || on_test {
            return;
        }
        if let Some(level) = self.level(w.rule, w.row, w.row) {
            out.push(self.finding_at(w.rule.id(), level, (w.line, w.column), w.message()));
        }
    }

    /// The level a rule's finding takes on a part, or `None` when it is off or allowed there.
    fn level(&self, rule: Rule, head: usize, body: usize) -> Option<Level> {
        let level = self.policy.enforce(rule).level()?;
        (!self.allows.allows(rule, head, body)).then_some(level)
    }

    fn judge_test(&self, test: &Test<'_>, m: &Measured, out: &mut Vec<Finding>) {
        let (head, body) = (test.head_row, test.opening_row());
        let limit = self.policy.test_length as usize;
        if m.lines.steps > limit
            && let Some(level) = self.level(Rule::TestLength, head, body)
        {
            let data = match m.lines.data {
                0 => String::new(),
                n => format!(", besides {n} lines of literal data"),
            };
            let message = format!(
                "test `{}` has {} lines of code{data}, over the limit of {limit}: split it into one test per case or behaviour, or move its setup into a helper",
                m.name, m.lines.steps
            );
            out.push(self.finding(Rule::TestLength.id(), level, test.node, message));
        }
        let (cyc, cog) = (m.complexity.cyclomatic, m.complexity.cognitive);
        if (cyc > self.policy.cyclomatic || cog > self.policy.cognitive)
            && let Some(level) = self.level(Rule::TestLogic, head, body)
        {
            let message = format!(
                "test `{}` has cyclomatic complexity {cyc} (limit {}) and cognitive complexity {cog} (limit {}): its loops and branches usually hold several cases, so make each case its own test or a row of a case table",
                m.name, self.policy.cyclomatic, self.policy.cognitive
            );
            out.push(self.finding(Rule::TestLogic.id(), level, test.node, message));
        }
    }

    fn judge_part(&self, part: &Part<'_>, lang: Lang, src: &[u8], out: &mut Vec<Finding>) {
        let lines = Lines::of(part.node, lang, src).total();
        let limit = self.policy.test_file_length as usize;
        if lines > limit
            && let Some(level) = self.level(Rule::TestFileLength, part.head, part.body)
        {
            let message = format!(
                "{} has {lines} lines of code, over the limit of {limit}: split it by the behaviour its tests cover",
                part.what
            );
            out.push(self.finding(Rule::TestFileLength.id(), level, part.node, message));
        }
    }

    fn judge_allows(&self, out: &mut Vec<Finding>) {
        for a in self.allows.all() {
            let Some(problem) = a.problem() else { continue };
            let fails = a
                .named()
                .any(|r| self.policy.enforce(r).level() == Some(Level::Error));
            let mut f = Finding::new(if fails { Level::Error } else { Level::Warning }, problem);
            f.file = Some(self.path.to_owned());
            f.line = Some(u32::try_from(a.row + 1).unwrap_or(u32::MAX));
            f.column = Some(u32::try_from(a.column + 1).unwrap_or(u32::MAX));
            f.rule = Some(ALLOW.to_owned());
            f.fix = Fix::None;
            out.push(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_scans_keep_the_full_checks_scope_and_attribution() {
        let text = "import os
import time

def helper():
    time.sleep(0.25)

def test_state():
    os.environ['MODE'] = 'x'
";
        for (path, test) in [
            ("tests/test_state.py", Some("test_state")),
            ("tests/helper.py", None),
        ] {
            let full = check_file(path, Lang::Python, text, &Policy::default()).unwrap();
            assert_eq!(full.waits.len(), 1);
            assert_eq!(full.waits[0].test, None);
            assert_eq!(full.shares.len(), 1);
            assert_eq!(full.shares[0].test.as_deref(), test);
            assert_eq!(waits_in_file(path, Lang::Python, text).unwrap(), full.waits);
            assert_eq!(
                shares_in_file(path, Lang::Python, text).unwrap(),
                full.shares
            );
        }
        let path = "app/helper.py";
        assert!(waits_in_file(path, Lang::Python, text).unwrap().is_empty());
        assert!(shares_in_file(path, Lang::Python, text).unwrap().is_empty());
    }
}
