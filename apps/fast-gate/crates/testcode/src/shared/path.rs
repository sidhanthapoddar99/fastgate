//! Files written at a fixed path: a write, a copy's target or a removal whose path is spelled
//! with literals, alone or joined to the shared temp folder or the home. Where it lands decides
//! what collides. A relative path in a function that changes the working directory is passed
//! over, because it then lands wherever the test moved to.

use super::{Act, Hit, args, call_parts, last_name};
use crate::find::{function_of, literal, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

/// Where a fixed path lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Spot {
    /// A fixed name in the machine's temp folder, shared by every run and worktree.
    SharedTemp,
    /// The developer's home.
    Home,
    /// Another fixed absolute path.
    Absolute,
    /// The checkout, next to the test's own source: shared by the tests of one checkout.
    Checkout,
    /// The working directory, the checkout under most runners.
    WorkingDir,
}

/// The calls that write or remove, and the argument that names the path.
fn target(lang: Lang, callee: &str) -> Option<usize> {
    let name = last_name(callee);
    match lang {
        Lang::Rust => {
            let first = [
                "fs::write",
                "File::create",
                "File::create_new",
                "fs::create_dir",
                "fs::create_dir_all",
                "fs::remove_file",
                "fs::remove_dir",
                "fs::remove_dir_all",
            ];
            let second = ["fs::copy", "fs::rename", "fs::hard_link", "fs::symlink"];
            if first.iter().any(|c| callee.ends_with(c)) {
                Some(0)
            } else {
                second.iter().any(|c| callee.ends_with(c)).then_some(1)
            }
        }
        Lang::Python => match callee {
            "os.makedirs" | "os.mkdir" | "os.remove" | "os.unlink" | "shutil.rmtree" => Some(0),
            "shutil.copy" | "shutil.copyfile" | "shutil.copytree" | "shutil.move" | "os.rename"
            | "os.replace" => Some(1),
            _ => None,
        },
        _ => match name {
            "writeFileSync" | "writeFile" | "appendFileSync" | "appendFile" | "mkdirSync"
            | "mkdir" | "rmSync" | "rm" | "unlinkSync" | "unlink" | "rmdirSync" => Some(0),
            "write" if callee == "Bun.write" => Some(0),
            "copyFileSync" | "copyFile" | "cpSync" | "renameSync" | "rename" | "symlinkSync" => {
                Some(1)
            }
            _ => None,
        },
    }
}

/// Python's path methods that write, on a `Path(..)` receiver.
const PATH_METHODS: [&str; 6] = [
    "write_text",
    "write_bytes",
    "mkdir",
    "touch",
    "unlink",
    "rmdir",
];

pub(super) fn detect<'t>(node: Node<'t>, lang: Lang, src: &[u8]) -> Option<Hit<'t>> {
    let (callee, list) = call_parts(node, src)?;
    let arg = match target(lang, callee) {
        Some(i) => *args(list).get(i)?,
        None if lang == Lang::Python => python_target(node, callee, list, src)?,
        None => return None,
    };
    let built = build(arg, src)?;
    let (spot, what) = spot(&built)?;
    let moves = function_of(node).is_some_and(|f| {
        let t = text(f, src);
        t.contains("chdir") || t.contains("set_current_dir")
    });
    if spot == Spot::WorkingDir && moves {
        return None;
    }
    Some(Hit {
        rule: Rule::TestSharedPath,
        act: Act::Takes,
        what,
        place: Some(spot),
        call: super::callee_shape(node, src),
        node,
    })
}

/// `open("x", "w")`'s path, or the receiver of `Path("x").write_text(..)`.
fn python_target<'t>(call: Node<'t>, callee: &str, list: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
    if callee == "open" {
        let all = args(list);
        let keyword = all.iter().find_map(|a| {
            let name = a.child_by_field_name("name").map(|n| text(n, src));
            (a.kind() == "keyword_argument" && name == Some("mode"))
                .then(|| a.child_by_field_name("value"))
                .flatten()
        });
        let positional = all.get(1).filter(|m| m.kind() == "string").copied();
        let mode = keyword
            .or(positional)
            .and_then(|m| literal(m, src))
            .unwrap_or_default();
        return mode
            .contains(['w', 'a', 'x', '+'])
            .then(|| all.first().copied())
            .flatten();
    }
    let function = call.child_by_field_name("function")?;
    let method = function
        .child_by_field_name("attribute")
        .map(|a| text(a, src))?;
    PATH_METHODS
        .contains(&method)
        .then(|| function.child_by_field_name("object"))
        .flatten()
}

/// The base a path is joined to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Plain,
    Temp,
    Home,
    Checkout,
}

/// The expressions that name the folder of the test's own source.
fn names_checkout(t: &str) -> bool {
    matches!(t, "__dirname" | "import.meta.dir" | "import.meta.dirname")
        || t.contains("CARGO_MANIFEST_DIR")
        || t.contains("__file__")
}

/// A path spelled with literals: its base and the literal rest.
struct Built {
    base: Base,
    rest: String,
}

/// The path a node spells, or `None` when any part of it is built at run time.
fn build(node: Node<'_>, src: &[u8]) -> Option<Built> {
    if let Some(s) = literal(node, src) {
        return Some(Built::at(Base::Plain, s));
    }
    let t = text(node, src);
    match node.kind() {
        "macro_invocation" | "identifier" | "member_expression" | "attribute"
            if names_checkout(t) =>
        {
            Some(Built::at(Base::Checkout, String::new()))
        }
        "reference_expression" | "parenthesized_expression" | "await_expression" | "await" => {
            build(super::args(node).last().copied()?, src)
        }
        "binary_operator" if text(node.child_by_field_name("operator")?, src) == "/" => {
            let left = node.child_by_field_name("left")?;
            join(&[left, node.child_by_field_name("right")?], src)
        }
        "call_expression" | "call" | "new_expression" => built_by_call(node, src),
        _ if reads_home(t) => Some(Built::at(Base::Home, String::new())),
        _ => None,
    }
}

/// `env::var("HOME")`, `os.environ["HOME"]`, `process.env.HOME`.
fn reads_home(t: &str) -> bool {
    t.contains("HOME") && (t.contains("env") || t.contains("environ"))
}

impl Built {
    fn at(base: Base, rest: String) -> Self {
        Self { base, rest }
    }
}

fn built_by_call(node: Node<'_>, src: &[u8]) -> Option<Built> {
    let (callee, list) = call_parts(node, src)?;
    let base = |b| {
        Some(Built {
            base: b,
            rest: String::new(),
        })
    };
    match last_name(callee) {
        "temp_dir" | "tmpdir" | "gettempdir" => base(Base::Temp),
        "dirname" | "abspath" | "realpath" if names_checkout(text(list, src)) => {
            base(Base::Checkout)
        }
        "home_dir" | "homedir" | "home" => base(Base::Home),
        "expanduser" => {
            let rest = literal(*args(list).first()?, src)?;
            Some(Built {
                base: Base::Home,
                rest: rest.strip_prefix('~')?.trim_start_matches('/').to_owned(),
            })
        }
        "new" | "from" | "Path" | "PurePath" | "PosixPath" | "resolve" => join(&args(list), src),
        "join" | "joinpath" => {
            let function = node.child_by_field_name("function")?;
            // A method on a path joins to its receiver; `path.join(..)` joins its arguments.
            let receiver = function.child_by_field_name("value").or_else(|| {
                function
                    .child_by_field_name("object")
                    .filter(|_| callee.ends_with("joinpath"))
            });
            let parts: Vec<Node<'_>> = receiver.into_iter().chain(args(list)).collect();
            join(&parts, src)
        }
        _ if reads_home(text(node, src)) => base(Base::Home),
        _ => None,
    }
}

/// Parts joined in order: the first may be a base, the rest must be literals.
fn join(parts: &[Node<'_>], src: &[u8]) -> Option<Built> {
    let (first, rest) = parts.split_first()?;
    let mut built = build(*first, src)?;
    for part in rest {
        let next = build(*part, src).filter(|b| b.base == Base::Plain)?;
        built.rest = if built.rest.is_empty() {
            next.rest
        } else {
            format!("{}/{}", built.rest.trim_end_matches('/'), next.rest)
        };
    }
    Some(built)
}

/// Where a built path lands and how to name it, or `None` when it collides with nothing.
fn spot(b: &Built) -> Option<(Spot, String)> {
    let rest = b.rest.trim_start_matches("./");
    match b.base {
        Base::Temp if !rest.is_empty() => Some((Spot::SharedTemp, format!("<temp>/{rest}"))),
        Base::Home => Some((Spot::Home, format!("~/{rest}"))),
        Base::Checkout if !rest.is_empty() => Some((Spot::Checkout, format!("<checkout>/{rest}"))),
        Base::Temp | Base::Checkout => None,
        Base::Plain => {
            let temp = ["/tmp/", "/var/tmp/", "/dev/shm/"]
                .iter()
                .any(|t| rest.starts_with(t));
            let device = rest.starts_with("/dev/") || rest.starts_with("/proc/");
            let spot = if temp {
                Spot::SharedTemp
            } else if rest.starts_with("~/") {
                Spot::Home
            } else if device || rest.is_empty() || rest == "." {
                return None;
            } else if rest.starts_with('/') {
                Spot::Absolute
            } else {
                Spot::WorkingDir
            };
            Some((spot, rest.to_owned()))
        }
    }
}
