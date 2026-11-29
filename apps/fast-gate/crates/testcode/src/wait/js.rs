//! JavaScript and TypeScript waits: `setTimeout` with a delay, `Bun.sleep`, a `sleep(ms)` or
//! `delay(ms)` helper, and `expect(..).toBeGreaterThanOrEqual(ms)` on a time measured with
//! `Date.now()` or `performance.now()`. Fake timers set up anywhere in the file count as in
//! force for `setTimeout` and the helpers, which are usually built on it. A `setTimeout` whose
//! handle is kept, in a file that calls `clearTimeout`, is taken for a watchdog and left alone.

use super::duration::eval;
use super::{Clock, Hit, Instead, Timers};
use crate::find::{children, text};
use crate::policy::Rule;
use tree_sitter::Node;

pub(super) fn detect<'t>(node: Node<'t>, src: &[u8], timers: Timers) -> Option<Hit<'t>> {
    if node.kind() != "call_expression" {
        return None;
    }
    let function = text(node.child_by_field_name("function")?, src);
    let args = args(node);
    let ms = |i: usize| args.get(i).and_then(|a| eval(*a, src));
    let (millis, clock, instead) = match function {
        "setTimeout" | "globalThis.setTimeout" | "window.setTimeout" => {
            let delay = args.get(1).map_or(Some(0.0), |a| eval(*a, src));
            (delay, Clock::JsTimer, Instead::JsTimers(timers))
        }
        "Bun.sleep" | "Bun.sleepSync" if !args.is_empty() => {
            (ms(0), Clock::Real, Instead::BunSleep(timers))
        }
        "sleep" | "delay" if args.len() == 1 => (ms(0), Clock::JsTimer, Instead::JsTimers(timers)),
        _ => return expect_bound(node, src, timers),
    };
    Some(Hit {
        rule: Rule::TestSleep,
        call: function.to_owned(),
        millis,
        node,
        instead,
        clock,
    })
}

/// Whether a `setTimeout`'s handle is kept in a variable, so it can be cleared: a watchdog that
/// costs nothing unless it fires, not a wait.
pub(super) fn kept(call: Node<'_>) -> bool {
    call.parent()
        .is_some_and(|p| matches!(p.kind(), "variable_declarator" | "assignment_expression"))
}

fn args<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    call.child_by_field_name("arguments")
        .map(|a| children(a).into_iter().filter(|n| n.is_named()).collect())
        .unwrap_or_default()
}

/// Whether an expression reads a measured time.
fn measured(t: &str) -> bool {
    t.contains("now()") || t.contains("elapsed")
}

/// `expect(Date.now() - started).toBeGreaterThanOrEqual(1000)`.
fn expect_bound<'t>(call: Node<'t>, src: &[u8], timers: Timers) -> Option<Hit<'t>> {
    let member = call.child_by_field_name("function")?;
    let matcher = text(member.child_by_field_name("property")?, src);
    if !matches!(matcher, "toBeGreaterThanOrEqual" | "toBeGreaterThan") {
        return None;
    }
    let subject = member.child_by_field_name("object")?;
    let expect = subject.child_by_field_name("function")?;
    let measured_arg = args(subject)
        .first()
        .is_some_and(|a| measured(text(*a, src)));
    if subject.kind() != "call_expression" || text(expect, src) != "expect" || !measured_arg {
        return None;
    }
    Some(Hit {
        rule: Rule::TestRealClock,
        call: format!("expect(..).{matcher}"),
        millis: args(call).first().and_then(|a| eval(*a, src)),
        node: call,
        instead: Instead::JsClock(timers),
        clock: Clock::Real,
    })
}
