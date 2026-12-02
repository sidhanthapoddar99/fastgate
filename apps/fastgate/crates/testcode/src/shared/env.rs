//! Changes to the process's environment and working directory: Rust's `set_var`, `remove_var`
//! and `set_current_dir`; Python's `os.environ` writes, `os.putenv` and `os.chdir`; and
//! JavaScript's `process.env` writes, `delete` and `process.chdir`. A change counts as restored
//! when the same key is removed, or set to a value that is not a literal, such as a saved one,
//! later in the same function, or written at all in a teardown: `afterEach`, `afterAll`,
//! `tearDown`, a `finally`, a fixture after a `yield` statement, or a `Drop`. A second literal is a
//! new change, not a restore. A key held in a variable may be any key; a literal key, whatever its
//! case, is only itself. A change under `mock.patch.dict(os.environ)` is scoped already, a patch of
//! another dictionary scopes nothing, and `monkeypatch.setenv` is no write at all.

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
    /// The key is a variable's value, not spelled out, so it may be any key.
    variable: bool,
    /// It sets a value spelled as a literal: a new value, not a saved one put back.
    literal: bool,
    node: Node<'t>,
    call: String,
    function: Option<usize>,
    teardown: bool,
    scoped: bool,
}

/// What one node writes.
struct Found {
    key: String,
    variable: bool,
    call: String,
    literal: bool,
}

impl Found {
    fn new(key: Key, call: &str, literal: bool) -> Option<Self> {
        Some(Self {
            key: key.0,
            variable: key.1,
            call: call.to_owned(),
            literal,
        })
    }
}

/// A key as written, and whether a variable holds it.
type Key = (String, bool);

fn fixed(key: &str) -> Key {
    (key.to_owned(), false)
}

/// Every write to the environment under `node`.
pub(super) fn writes<'t>(node: Node<'t>, lang: Lang, src: &[u8], out: &mut Vec<Write<'t>>) {
    if let Some(found) = write_of(node, lang, src) {
        out.push(Write {
            key: found.key,
            variable: found.variable,
            literal: found.literal,
            node,
            call: found.call,
            function: function_of(node).map(|f| f.id()),
            teardown: in_teardown(node, src),
            scoped: in_scope_guard(node, src),
        });
    }
    for child in children(node) {
        writes(child, lang, src, out);
    }
}

/// Whether `o` puts back what `w` changed: the same key written in a teardown, or later in the
/// same function with a removal or a value that is not a literal, such as a saved one.
fn restores(o: &Write<'_>, w: &Write<'_>) -> bool {
    // A key held in a variable, as in a loop over saved names, may be any key.
    let same_key = o.key == w.key || o.key == ALL || w.key == ALL || o.variable;
    let later = o.node.start_byte() > w.node.start_byte();
    same_key && (o.teardown || (later && !o.literal && o.function == w.function))
}

/// The writes nothing restores.
pub(super) fn unrestored<'t>(writes: &[Write<'t>]) -> Vec<Hit<'t>> {
    writes
        .iter()
        .filter(|w| !w.teardown && !w.scoped)
        // A write that puts back an earlier one is the restore, not a change of its own.
        .filter(|w| !writes.iter().any(|o| restores(o, w) || restores(w, o)))
        .map(|w| Hit {
            rule: Rule::TestGlobalEnv,
            act: Act::Changes,
            what: match w.key.as_str() {
                ALL => "the environment".to_owned(),
                CWD => "the working directory".to_owned(),
                key if w.variable => format!("the environment variables `{key}` names"),
                key => format!("environment variable `{key}`"),
            },
            place: None,
            call: w.call.clone(),
            node: w.node,
        })
        .collect()
}

/// A key as written: a literal's text, or a name, which holds a key when it is a variable such as
/// `name` in `process.env[name]`, and is the key itself when it is a constant such as
/// `WRITE_VARIABLE`, or a property as in `process.env.TOKEN`.
fn key_of(node: Node<'_>, src: &[u8]) -> Key {
    if let Some(l) = literal(node, src) {
        return (l, false);
    }
    let name = text(node, src);
    let variable = node.kind() == "identifier"
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (name.to_owned(), variable)
}

fn is_literal(node: Option<Node<'_>>, src: &[u8]) -> bool {
    node.is_some_and(|n| {
        literal(n, src).is_some() || n.kind().contains("integer") || n.kind() == "number"
    })
}

/// What a node writes, when it writes the environment.
fn write_of(node: Node<'_>, lang: Lang, src: &[u8]) -> Option<Found> {
    match lang {
        Lang::Rust => rust(node, src),
        Lang::Python => python(node, src),
        _ => js(node, src),
    }
}

fn named(list: Node<'_>) -> Vec<Node<'_>> {
    children(list)
        .into_iter()
        .filter(|n| n.is_named())
        .collect()
}

fn rust(node: Node<'_>, src: &[u8]) -> Option<Found> {
    let (callee, list) = call_parts(node, src)?;
    let args = named(list);
    if callee.ends_with("set_current_dir") {
        return Found::new(fixed(CWD), callee, is_literal(args.first().copied(), src));
    }
    let set = callee.ends_with("env::set_var");
    if !set && !callee.ends_with("env::remove_var") {
        return None;
    }
    let value = args.get(1).copied().filter(|_| set);
    Found::new(key_of(*args.first()?, src), callee, is_literal(value, src))
}

/// The key of `os.environ[..]`.
fn environ(n: Node<'_>, src: &[u8]) -> Option<Key> {
    let value = n.child_by_field_name("value")?;
    (n.kind() == "subscript" && text(value, src) == "os.environ")
        .then(|| n.child_by_field_name("subscript").map(|k| key_of(k, src)))
        .flatten()
}

fn python(node: Node<'_>, src: &[u8]) -> Option<Found> {
    match node.kind() {
        "assignment" | "augmented_assignment" => {
            let key = environ(node.child_by_field_name("left")?, src)?;
            let value = node.child_by_field_name("right");
            Found::new(key, "os.environ[..] =", is_literal(value, src))
        }
        "delete_statement" => {
            let target = named(node).first().copied()?;
            Found::new(environ(target, src)?, "del os.environ[..]", false)
        }
        _ => {
            let (callee, list) = call_parts(node, src)?;
            let args = named(list);
            match callee {
                "os.chdir" => {
                    Found::new(fixed(CWD), callee, is_literal(args.first().copied(), src))
                }
                "os.environ.update" | "os.environ.clear" => Found::new(fixed(ALL), callee, false),
                "os.environ.pop" | "os.unsetenv" => {
                    Found::new(key_of(*args.first()?, src), callee, false)
                }
                "os.environ.setdefault" | "os.putenv" => Found::new(
                    key_of(*args.first()?, src),
                    callee,
                    is_literal(args.get(1).copied(), src),
                ),
                _ => None,
            }
        }
    }
}

/// The key of `process.env.KEY` or `process.env["KEY"]`; `*` for `process.env` itself.
fn env_key(n: Node<'_>, src: &[u8]) -> Option<Key> {
    if text(n, src) == "process.env" {
        return Some(fixed(ALL));
    }
    let object = n.child_by_field_name("object")?;
    if text(object, src) != "process.env" {
        return None;
    }
    if let Some(p) = n.child_by_field_name("property") {
        return Some(fixed(text(p, src)));
    }
    Some(key_of(n.child_by_field_name("index")?, src))
}

fn js(node: Node<'_>, src: &[u8]) -> Option<Found> {
    match node.kind() {
        "assignment_expression" | "augmented_assignment_expression" => {
            let key = env_key(node.child_by_field_name("left")?, src)?;
            Found::new(
                key,
                "process.env.. =",
                is_literal(node.child_by_field_name("right"), src),
            )
        }
        "unary_expression" if text(node.child_by_field_name("operator")?, src) == "delete" => {
            let key = env_key(node.child_by_field_name("argument")?, src)?;
            Found::new(key, "delete process.env..", false)
        }
        _ => {
            let (callee, list) = call_parts(node, src)?;
            let args = named(list);
            let env_first = args.first().is_some_and(|a| text(*a, src) == "process.env");
            match callee {
                "process.chdir" => {
                    Found::new(fixed(CWD), callee, is_literal(args.first().copied(), src))
                }
                "Object.assign" if env_first => Found::new(fixed(ALL), callee, true),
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
                name == "tearDown"
                    || name == "drop"
                    || name.starts_with("teardown")
                    || yields_before(n, node)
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

/// Whether `function` holds a `yield` that ends before `node` starts: a fixture's teardown follows
/// it. The word in a comment or a string is no `yield`.
fn yields_before(function: Node<'_>, node: Node<'_>) -> bool {
    let mut stack = vec![function];
    while let Some(n) = stack.pop() {
        if n.kind() == "yield" && n.end_byte() <= node.start_byte() {
            return true;
        }
        stack.extend(
            children(n)
                .into_iter()
                .filter(|c| c.start_byte() < node.start_byte()),
        );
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
        let head: String = head.chars().filter(|c| !c.is_whitespace()).collect();
        if [
            "patch.dict(os.environ",
            "patch.dict(\"os.environ\"",
            "patch.dict('os.environ'",
        ]
        .iter()
        .any(|p| head.contains(p))
        {
            return true;
        }
        at = n.parent();
    }
    false
}
