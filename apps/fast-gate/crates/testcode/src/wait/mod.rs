//! Waits on the real clock in test code: a fixed sleep, and an assertion that real time passed,
//! which makes the test wait for a real timer. Each is found by its call, with its duration when
//! the code spells it as a literal, and comes with the fake clock or the wait that would serve
//! instead. A heuristic, because a real wait can be the point of a test, so these rules warn at
//! most. A wait a fake clock already in force makes free is kept but not reported.

mod advice;
mod duration;
mod js;
mod python;
mod rust;

pub use advice::{Instead, Timers};

use crate::find::{Test, children, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

/// Which fake clock, when in force, makes a wait cost nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    /// Tokio's paused clock: `start_paused = true` on the test, or `time::pause()` in it.
    Tokio,
    /// JavaScript fake timers, set up anywhere in the file.
    JsTimer,
    /// No fake clock reaches it.
    Real,
}

/// One wait a detector found, in the tree it was found in.
struct Hit<'t> {
    rule: Rule,
    call: String,
    millis: Option<f64>,
    node: Node<'t>,
    instead: Instead,
    clock: Clock,
}

/// One wait on the real clock in test code.
#[derive(Debug, Clone, PartialEq)]
pub struct Wait {
    /// `test-sleep` or `test-real-clock`.
    pub rule: Rule,
    /// The call as written, such as `tokio::time::sleep`.
    pub call: String,
    /// The duration when the code spells it as a literal.
    pub millis: Option<f64>,
    /// 1-based.
    pub line: u32,
    pub column: u32,
    /// The test it is in; `None` in a helper.
    pub test: Option<String>,
    /// Inside a closure, a callback or a task the test starts, so it costs only as long as the
    /// test waits for that.
    pub in_callback: bool,
    /// A fake clock already in force makes it free, so it is not reported.
    pub faked: bool,
    pub instead: Instead,
    /// The 0-based row of the call, and the head and body rows of its test, for allow comments.
    pub row: usize,
    pub test_rows: Option<(usize, usize)>,
}

struct Ctx<'s> {
    lang: Lang,
    src: &'s [u8],
    fake_timers: bool,
    /// The file clears a timer, so a `setTimeout` it keeps may be a watchdog.
    clears_timers: bool,
    timers: Timers,
}

/// Every wait in `scopes`, the parts of the file that are test code.
pub fn find(lang: Lang, src: &[u8], scopes: &[Node<'_>], tests: &[Test<'_>]) -> Vec<Wait> {
    let whole = std::str::from_utf8(src).unwrap_or("");
    let ctx = Ctx {
        lang,
        src,
        fake_timers: whole.contains("useFakeTimers("),
        clears_timers: whole.contains("clearTimeout("),
        timers: Timers::of(whole),
    };
    let mut hits = Vec::new();
    for scope in scopes {
        walk(*scope, &ctx, &mut hits);
    }
    hits.into_iter()
        .filter(|h| h.millis != Some(0.0))
        .map(|h| place(h, &ctx, tests))
        .collect()
}

fn walk<'t>(node: Node<'t>, ctx: &Ctx<'_>, out: &mut Vec<Hit<'t>>) {
    let found = match ctx.lang {
        Lang::Rust => rust::detect(node, ctx.src),
        Lang::Python => python::detect(node, ctx.src),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js::detect(node, ctx.src, ctx.timers)
            .filter(|h| !(ctx.clears_timers && js::kept(h.node))),
    };
    out.extend(found);
    out.extend(pg_sleeps(node, ctx.src));
    for child in children(node) {
        walk(child, ctx, out);
    }
}

/// `pg_sleep(n)` in a string literal: SQL a test sends, which sleeps on PostgreSQL's clock.
fn pg_sleeps<'t>(node: Node<'t>, src: &[u8]) -> Vec<Hit<'t>> {
    const KINDS: [&str; 4] = [
        "string_literal",
        "raw_string_literal",
        "string",
        "template_string",
    ];
    if !KINDS.contains(&node.kind()) {
        return Vec::new();
    }
    let body = text(node, src);
    body.match_indices("pg_sleep(")
        .map(|(at, call)| {
            let rest = &body[at + call.len()..];
            let arg = rest.split(')').next().unwrap_or("").trim();
            Hit {
                rule: Rule::TestSleep,
                call: "pg_sleep".to_owned(),
                millis: duration::number(arg).map(|s| s * 1000.0),
                node,
                instead: Instead::Postgres,
                clock: Clock::Real,
            }
        })
        .collect()
}

fn place(hit: Hit<'_>, ctx: &Ctx<'_>, tests: &[Test<'_>]) -> Wait {
    let test = innermost(tests, hit.node);
    let faked = match hit.clock {
        Clock::Tokio => test.is_some_and(|t| paused(t, ctx.src)),
        Clock::JsTimer => ctx.fake_timers,
        Clock::Real => false,
    };
    let at = hit.node.start_position();
    let one = |n: usize| u32::try_from(n + 1).unwrap_or(u32::MAX);
    Wait {
        rule: hit.rule,
        call: hit.call,
        millis: hit.millis,
        line: one(at.row),
        column: one(at.column),
        test: test.map(|t| t.name.clone()),
        in_callback: in_callback(hit.node, test.map(|t| t.body), ctx),
        faked,
        instead: hit.instead,
        row: at.row,
        test_rows: test.map(|t| (t.head_row, t.body.start_position().row)),
    }
}

/// The smallest test whose source holds the node.
fn innermost<'a, 't>(tests: &'a [Test<'t>], node: Node<'_>) -> Option<&'a Test<'t>> {
    tests
        .iter()
        .filter(|t| {
            t.node.start_byte() <= node.start_byte() && node.end_byte() <= t.node.end_byte()
        })
        .min_by_key(|t| t.node.end_byte() - t.node.start_byte())
}

/// Whether a Rust test runs on tokio's paused clock.
fn paused(test: &Test<'_>, src: &[u8]) -> bool {
    let start = match test.head_row {
        0 => 0,
        row => src
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .nth(row - 1)
            .map_or(0, |(i, _)| i + 1),
    };
    let head = String::from_utf8_lossy(&src[start..test.node.start_byte()]).replace(' ', "");
    head.contains("start_paused=true") || text(test.body, src).contains("time::pause()")
}

/// Whether a closure, a nested function or an async block stands between the node and the
/// test's body, or in a helper the function it is in. The executor of a `new Promise(..)` does
/// not count, because the test awaits it.
fn in_callback(node: Node<'_>, body: Option<Node<'_>>, ctx: &Ctx<'_>) -> bool {
    const HELPERS: [&str; 4] = [
        "function_item",
        "function_definition",
        "function_declaration",
        "method_definition",
    ];
    const KINDS: [&str; 7] = [
        "closure_expression",
        "async_block",
        "lambda",
        "function_definition",
        "arrow_function",
        "function_expression",
        "function",
    ];
    let end = |n: &Node<'_>| match body {
        Some(b) => n.id() == b.id(),
        None => HELPERS.contains(&n.kind()),
    };
    let mut at = node.parent();
    while let Some(n) = at.filter(|n| !end(n)) {
        if KINDS.contains(&n.kind()) && !promise_executor(n, ctx.src) {
            return true;
        }
        at = n.parent();
    }
    false
}

fn promise_executor(function: Node<'_>, src: &[u8]) -> bool {
    function
        .parent()
        .and_then(|args| args.parent())
        .is_some_and(|new| {
            new.kind() == "new_expression"
                && new
                    .child_by_field_name("constructor")
                    .is_some_and(|c| text(c, src) == "Promise")
        })
}

/// The operands of a comparison, measured side first, when it says a measured time is at least
/// a bound: `measured >= bound`, `measured > bound`, or the same turned round.
fn lower_bound<'t>(node: Node<'t>, src: &[u8], measured: fn(&str) -> bool) -> Option<Node<'t>> {
    let (left, op, right) = match node.kind() {
        "binary_expression" => (
            node.child_by_field_name("left")?,
            text(node.child_by_field_name("operator")?, src),
            node.child_by_field_name("right")?,
        ),
        "comparison_operator" => match children(node).as_slice() {
            [l, op, r] => (*l, text(*op, src), *r),
            _ => return None,
        },
        _ => return None,
    };
    let (m, bound) = match op {
        ">=" | ">" => (left, right),
        "<=" | "<" => (right, left),
        _ => return None,
    };
    (measured(text(m, src)) && !measured(text(bound, src))).then_some(bound)
}

/// The first lower bound on a measured time anywhere under `node`.
fn first_lower_bound<'t>(
    node: Node<'t>,
    src: &[u8],
    measured: fn(&str) -> bool,
) -> Option<Node<'t>> {
    lower_bound(node, src, measured).or_else(|| {
        children(node)
            .into_iter()
            .find_map(|c| first_lower_bound(c, src, measured))
    })
}

impl Wait {
    /// The finding's message: what waits, how long, and what to use instead.
    pub fn message(&self) -> String {
        let who = self
            .test
            .as_ref()
            .map_or_else(|| "test code".to_owned(), |t| format!("test `{t}`"));
        let call = &self.call;
        let instead = self.instead.advice();
        if self.rule == Rule::TestRealClock {
            let span = self.millis.map_or_else(|| "a set span".to_owned(), show);
            return format!(
                "{who} asserts that at least {span} of real time passed (`{call}`), so every run waits for a real timer. Instead, {instead}"
            );
        }
        let span = self.millis.map_or_else(|| "a set time".to_owned(), show);
        let callback = if self.in_callback {
            ", inside a callback or a task the test starts,"
        } else {
            ""
        };
        format!(
            "{who} waits {span} on the real clock (`{call}`){callback}: a fixed wait costs its full length on every run and is flaky on a busy machine. Instead, {instead}"
        )
    }
}

/// A duration for people: `250 ms`, `1.5 s`, `85 s`.
pub fn show(ms: f64) -> String {
    let trim = |v: f64| {
        let s = format!("{v:.1}");
        s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
    };
    if ms >= 1000.0 {
        format!("{} s", trim(ms / 1000.0))
    } else {
        format!("{} ms", trim(ms))
    }
}
