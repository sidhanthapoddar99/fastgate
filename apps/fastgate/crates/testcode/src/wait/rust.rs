//! Rust waits: `std::thread::sleep`, an awaited `tokio::time::sleep`, and an `assert!` that a
//! measured `elapsed()` is at least a duration. A sleep that is not awaited is a timer future,
//! such as a branch of `select!` or the bound of a `timeout`, and is left alone. Code inside
//! other macros is token trees, not expressions, so a sleep in `tokio::join!` is not seen.

use super::duration::rust_millis;
use super::{Clock, Hit, Instead, first_lower_bound};
use crate::find::{children, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

pub(super) fn detect<'t>(node: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    match node.kind() {
        "call_expression" => sleep(node, src),
        "macro_invocation" => elapsed_assert(node, src),
        _ => None,
    }
}

fn sleep<'t>(call: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    let function = text(call.child_by_field_name("function")?, src);
    let awaited = call
        .parent()
        .is_some_and(|p| p.kind() == "await_expression");
    let (clock, instead) = if function.ends_with("thread::sleep") {
        (Clock::Real, Instead::RustCondition)
    } else if awaited && (function == "sleep" || function.ends_with("time::sleep")) {
        (Clock::Tokio, Instead::TokioPaused)
    } else {
        return None;
    };
    let args = call.child_by_field_name("arguments")?;
    let arg = children(args).into_iter().find(|a| a.is_named())?;
    Some(Hit {
        rule: Rule::TestSleep,
        call: function.to_owned(),
        millis: rust_millis(arg, src),
        node: call,
        instead,
        clock,
    })
}

/// `assert!(started.elapsed() >= Duration::from_secs(84))`: the macro's arguments are parsed
/// again as an expression, because a macro holds tokens, not a syntax tree.
fn elapsed_assert<'t>(mac: Node<'t>, src: &[u8]) -> Option<Hit<'t>> {
    let name = text(mac.child_by_field_name("macro")?, src);
    if !matches!(name.rsplit("::").next(), Some("assert" | "debug_assert")) {
        return None;
    }
    let args = text(
        children(mac)
            .into_iter()
            .find(|c| c.kind() == "token_tree")?,
        src,
    );
    if !args.contains("elapsed") {
        return None;
    }
    let wrapped = format!("fn f() {{ let _ = {args}; }}");
    let tree = Lang::Rust.parse(&wrapped).ok()?;
    let bound = first_lower_bound(tree.root_node(), wrapped.as_bytes(), |t| {
        t.contains("elapsed")
    })?;
    Some(Hit {
        rule: Rule::TestRealClock,
        call: format!("{name}!(.. elapsed() >= ..)"),
        millis: rust_millis(bound, wrapped.as_bytes()),
        node: mac,
        instead: Instead::RustDeadline,
        clock: Clock::Real,
    })
}
