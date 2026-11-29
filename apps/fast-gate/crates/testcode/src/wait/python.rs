//! Python waits: `time.sleep`, a bare `sleep`, an awaited `asyncio`, `anyio` or `trio` sleep, and
//! an `assert` or `assertGreaterEqual` that a measured time is at least a number of seconds.
//! freezegun and time-machine move the clock the code reads but do not replace `time.sleep`, so
//! no Python sleep counts as faked.

use super::duration::eval;
use super::{Clock, Hit, Instead, first_lower_bound};
use crate::find::{children, text};
use crate::policy::Rule;
use tree_sitter::Node;

pub(super) fn detect<'t>(node: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    match node.kind() {
        "call" => sleep(node, src).or_else(|| assert_method(node, src)),
        "assert_statement" => {
            let bound = first_lower_bound(node, src, measured)?;
            Some(clock_hit(node, "assert", seconds(bound, src)))
        }
        _ => None,
    }
}

/// Whether an expression reads a measured time.
fn measured(t: &str) -> bool {
    ["elapsed", "monotonic(", "perf_counter(", "time.time("]
        .iter()
        .any(|m| t.contains(m))
}

fn args<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    call.child_by_field_name("arguments")
        .map(|a| {
            children(a)
                .into_iter()
                .filter(|n| n.is_named() && n.kind() != "keyword_argument")
                .collect()
        })
        .unwrap_or_default()
}

fn seconds(node: Node<'_>, src: &[u8]) -> Option<f64> {
    eval(node, src).map(|s| s * 1000.0)
}

fn sleep<'t>(call: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    let function = text(call.child_by_field_name("function")?, src);
    let awaited = call.parent().is_some_and(|p| p.kind() == "await");
    let sleeps = match function {
        "time.sleep" | "sleep" => true,
        "asyncio.sleep" | "anyio.sleep" | "trio.sleep" => awaited,
        _ => false,
    };
    let arg = *args(call).first().filter(|_| sleeps)?;
    Some(Hit {
        rule: Rule::TestSleep,
        call: function.to_owned(),
        millis: seconds(arg, src),
        node: call,
        instead: Instead::PythonCondition,
        clock: Clock::Real,
    })
}

/// `self.assertGreaterEqual(elapsed, 5)` and `assertGreater`.
fn assert_method<'t>(call: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    let function = text(call.child_by_field_name("function")?, src);
    let method = function.rsplit('.').next()?;
    if !matches!(method, "assertGreaterEqual" | "assertGreater") {
        return None;
    }
    match args(call).as_slice() {
        [m, bound, ..] if measured(text(*m, src)) => {
            Some(clock_hit(call, method, seconds(*bound, src)))
        }
        _ => None,
    }
}

fn clock_hit<'t>(node: Node<'t>, what: &str, millis: Option<f64>) -> Hit<'t> {
    Hit {
        rule: Rule::TestRealClock,
        call: format!("{what} elapsed >= .."),
        millis,
        node,
        instead: Instead::PythonClock,
        clock: Clock::Real,
    }
}
