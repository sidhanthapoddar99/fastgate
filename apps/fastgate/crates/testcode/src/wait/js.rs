//! JavaScript and TypeScript waits: `setTimeout` with a delay, `Bun.sleep`, a `sleep(ms)` or
//! `delay(ms)` helper, and `expect(..).toBeGreaterThanOrEqual(ms)` on a time measured with
//! `Date.now()` or `performance.now()`. Fake timers set up by a call anywhere in the file count as
//! in force for `setTimeout` and the helpers, which are usually built on it; a comment that names
//! them sets up nothing. A `setTimeout` whose handle is kept in a variable that a `clearTimeout`
//! call clears is taken for a watchdog and left alone.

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

/// Whether a hit is a `setTimeout` whose handle is kept in a variable that one of `cleared`
/// clears: a watchdog that costs nothing unless it fires, not a wait.
pub(super) fn watchdog(hit: &Hit<'_>, src: &[u8], cleared: &[String]) -> bool {
    let timer = matches!(
        hit.call.as_str(),
        "setTimeout" | "globalThis.setTimeout" | "window.setTimeout"
    );
    let kept_in = hit.node.parent().and_then(|p| match p.kind() {
        "variable_declarator" => p.child_by_field_name("name"),
        "assignment_expression" => p.child_by_field_name("left"),
        _ => None,
    });
    timer && kept_in.is_some_and(|n| cleared.iter().any(|c| c == text(n, src)))
}

/// What the file's calls show: whether one sets up fake timers, and the handles `clearTimeout`
/// clears.
pub(super) fn setup(root: Node<'_>, src: &[u8]) -> (bool, Vec<String>) {
    let mut fake = false;
    let mut cleared = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "call_expression"
            && let Some(f) = n.child_by_field_name("function")
        {
            let name = text(f, src);
            fake |= name.rsplit('.').next() == Some("useFakeTimers");
            if matches!(
                name,
                "clearTimeout" | "globalThis.clearTimeout" | "window.clearTimeout"
            ) {
                cleared.extend(args(n).first().map(|a| text(*a, src).to_owned()));
            }
        }
        stack.extend(children(n));
    }
    (fake, cleared)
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
