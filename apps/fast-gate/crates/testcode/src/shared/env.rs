//! Changes to the process's environment and working directory: Rust's `set_var`, `remove_var`
//! and `set_current_dir`; Python's `os.environ` writes, `os.putenv` and `os.chdir`; and
//! JavaScript's `process.env` writes, `delete` and `process.chdir`. A change counts as restored
//! when the same key is written again in the same function, as a `finally` or a saved value
//! does, or in a teardown: `afterEach`, `afterAll`, `tearDown`, a fixture after its `yield`, or
//! a `Drop`. A change under `mock.patch.dict(os.environ)` is scoped already, and
//! `monkeypatch.setenv` is no write at all.

use super::{Act, Hit, call_parts};
use crate::find::{children, function_of, literal, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

/// Any key: a write that sets or restores the whole environment.
const ALL: &str = "*";
/// The working directory, which a change of directory sets.
const CWD: &str = "cwd";

pub(super) struct Write<'t> {
    key: String,
    node: Node<'t>,
    call: String,
    function: Option<usize>,
    teardown: bool,
    scoped: bool,
}

/// Every write to the environment under `node`.
pub(super) fn writes<'t>(node: Node<'t>, lang: Lang, src: &[u8], out: &mut Vec<Write<'t>>) {
    if let Some((key, call)) = write_of(node, lang, src) {
        out.push(Write {
            key,
            node,
            call,
            function: function_of(node).map(|f| f.id()),
            teardown: in_teardown(node, src),
            scoped: in_scope_guard(node, src),
        });
    }
    for child in children(node) {
        writes(child, lang, src, out);
    }
}

/// The writes nothing restores.
pub(super) fn unrestored<'t>(writes: &[Write<'t>]) -> Vec<Hit<'t>> {
    let same_key = |a: &Write<'_>, b: &Write<'_>| a.key == b.key || a.key == ALL || b.key == ALL;
    writes
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.teardown && !w.scoped)
        .filter(|(i, w)| {
            !writes
                .iter()
                .enumerate()
                .any(|(j, o)| j != *i && same_key(w, o) && (o.teardown || o.function == w.function))
        })
        .map(|(_, w)| Hit {
            rule: Rule::TestGlobalEnv,
            act: Act::Changes,
            what: match w.key.as_str() {
                ALL => "the environment".to_owned(),
                CWD => "the working directory".to_owned(),
                key => format!("environment variable `{key}`"),
            },
            place: None,
            call: w.call.clone(),
            node: w.node,
        })
        .collect()
}

fn key_of(node: Node<'_>, src: &[u8]) -> String {
    literal(node, src).unwrap_or_else(|| text(node, src).to_owned())
}

/// The key a node writes and the call as written, when it writes the environment.
fn write_of(node: Node<'_>, lang: Lang, src: &[u8]) -> Option<(String, String)> {
    match lang {
        Lang::Rust => rust(node, src),
        Lang::Python => python(node, src),
        _ => js(node, src),
    }
}

fn first_arg<'t>(list: Node<'t>) -> Option<Node<'t>> {
    children(list).into_iter().find(|n| n.is_named())
}

fn rust(node: Node<'_>, src: &[u8]) -> Option<(String, String)> {
    let (callee, list) = call_parts(node, src)?;
    if callee.ends_with("set_current_dir") {
        return Some((CWD.to_owned(), callee.to_owned()));
    }
    let sets = callee.ends_with("env::set_var") || callee.ends_with("env::remove_var");
    sets.then(|| Some((key_of(first_arg(list)?, src), callee.to_owned())))
        .flatten()
}

fn python(node: Node<'_>, src: &[u8]) -> Option<(String, String)> {
    let environ = |n: Node<'_>| {
        (n.kind() == "subscript" && text(n.child_by_field_name("value")?, src) == "os.environ")
            .then(|| n.child_by_field_name("subscript").map(|k| key_of(k, src)))
            .flatten()
    };
    match node.kind() {
        "assignment" | "augmented_assignment" => Some((
            environ(node.child_by_field_name("left")?)?,
            "os.environ[..] =".to_owned(),
        )),
        "delete_statement" => {
            let target = children(node).into_iter().find(|n| n.is_named())?;
            Some((environ(target)?, "del os.environ[..]".to_owned()))
        }
        _ => {
            let (callee, list) = call_parts(node, src)?;
            match callee {
                "os.chdir" => Some((CWD.to_owned(), callee.to_owned())),
                "os.environ.update" | "os.environ.clear" => {
                    Some((ALL.to_owned(), callee.to_owned()))
                }
                "os.environ.pop" | "os.environ.setdefault" | "os.putenv" | "os.unsetenv" => {
                    Some((key_of(first_arg(list)?, src), callee.to_owned()))
                }
                _ => None,
            }
        }
    }
}

fn js(node: Node<'_>, src: &[u8]) -> Option<(String, String)> {
    let env_key = |n: Node<'_>| -> Option<String> {
        let t = text(n, src);
        if t == "process.env" {
            return Some(ALL.to_owned());
        }
        let object = n.child_by_field_name("object")?;
        if text(object, src) != "process.env" {
            return None;
        }
        let key = n
            .child_by_field_name("property")
            .or_else(|| n.child_by_field_name("index"))?;
        Some(key_of(key, src))
    };
    match node.kind() {
        "assignment_expression" | "augmented_assignment_expression" => Some((
            env_key(node.child_by_field_name("left")?)?,
            "process.env.. =".to_owned(),
        )),
        "unary_expression" if text(node.child_by_field_name("operator")?, src) == "delete" => {
            Some((
                env_key(node.child_by_field_name("argument")?)?,
                "delete process.env..".to_owned(),
            ))
        }
        _ => {
            let (callee, list) = call_parts(node, src)?;
            match callee {
                "process.chdir" => Some((CWD.to_owned(), callee.to_owned())),
                "Object.assign"
                    if first_arg(list).is_some_and(|a| text(a, src) == "process.env") =>
                {
                    Some((ALL.to_owned(), callee.to_owned()))
                }
                _ => None,
            }
        }
    }
}

/// Whether the node runs as a teardown, or in a `finally`.
fn in_teardown(node: Node<'_>, src: &[u8]) -> bool {
    let mut at = node.parent();
    while let Some(n) = at {
        let teardown = match n.kind() {
            "finally_clause" => true,
            "call_expression" => n
                .child_by_field_name("function")
                .is_some_and(|f| matches!(text(f, src), "afterEach" | "afterAll")),
            "function_definition" | "function_item" => {
                let name = n.child_by_field_name("name").map_or("", |x| text(x, src));
                let after_yield =
                    text(n, src)[..node.start_byte() - n.start_byte()].contains("yield");
                name == "tearDown" || name == "drop" || name.starts_with("teardown") || after_yield
            }
            _ => false,
        };
        if teardown {
            return true;
        }
        at = n.parent();
    }
    false
}

/// Whether a `mock.patch.dict(os.environ, ..)` scopes the node: a `with` around it, or a
/// decorator on its function.
fn in_scope_guard(node: Node<'_>, src: &[u8]) -> bool {
    let mut at = node.parent();
    while let Some(n) = at {
        let head = match n.kind() {
            "with_statement" => n.child_by_field_name("body").map_or("", |_| {
                children(n)
                    .into_iter()
                    .find(|c| c.kind() == "with_clause")
                    .map_or("", |c| text(c, src))
            }),
            "decorated_definition" => {
                let end = n
                    .child_by_field_name("definition")
                    .map_or(n.start_byte(), |d| d.start_byte());
                std::str::from_utf8(&src[n.start_byte()..end]).unwrap_or("")
            }
            _ => "",
        };
        if head.contains("patch.dict") {
            return true;
        }
        at = n.parent();
    }
    false
}
