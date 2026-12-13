//! Parsing and validating `--set <key>=<value>` overrides for the flags layer.

use crate::config::load::{Layer, LayerKind, migrate};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Table, Value};
use fastgate_diag::{Diagnostic, codes};

/// Canonical non-target keys accepted by `--set` (new names only).
const ALLOWED_KEYS: &[&str] = &[
    "general.tier",
    "test.budget",
    "test.fail-fast",
    "test.threads",
    "lint.threads",
    "format.threads",
    "typecheck.threads",
    "rust.threads",
    "rust.test.threads",
    "rust.test.budget",
    "rust.test.build-once",
    "rust.test.one-target",
    "rust.test.profile.opt-level",
    "rust.test.profile.debug",
    "rust.test.profile.incremental",
    "rust.test.profile.codegen-units",
    "rust.test.profile.split-debuginfo",
    "rust.test.profile.dependencies.opt-level",
    "rust.test.profile.dependencies.debug",
    "rust.test.profile.dependencies.codegen-units",
    "rust.test.profile.dependencies.split-debuginfo",
    "rust.lint.threads",
    "rust.typecheck.threads",
    "typescript.threads",
    "typescript.lint.threads",
    "typescript.format.threads",
    "typescript.typecheck.threads",
    "python.threads",
    "python.lint.threads",
    "python.typecheck.threads",
    "python.typecheck.mypy.incremental",
    "go.threads",
    "go.test.threads",
    "go.test.budget",
    "cache.env-mode",
];

/// Package-level profile fields accepted under `rust.test.profile.package.<crate>.<field>`.
const ALLOWED_PACKAGE_PROFILE_FIELDS: &[&str] =
    &["opt-level", "debug", "codegen-units", "split-debuginfo"];

/// Scope keys that may only be set in the project file, never via `--set`.
const SCOPE_ONLY_KEYS: &[&str] = &[
    "rust.all-targets",
    "rust.no-deps",
    "rust.lint.all-targets",
    "rust.lint.no-deps",
    "rust.typecheck.all-targets",
    "rust.typecheck.no-deps",
];

/// Machine-only top-level sections refused in `--set` with a targeted message.
const MACHINE_SECTIONS: &[&str] = &["ram", "reserve", "retention", "db", "builds", "stores"];

/// Target fields `--set` may override on an existing target.
const ALLOWED_TARGET_FIELDS: &[&str] = &["budget", "threads", "timeout"];

/// Parses one `--set <key>=<value>` string and inserts it into the flags layer tree.
pub(crate) fn apply(root: &mut Node, raw: &str) -> fastgate_diag::Result<()> {
    let Some((raw_key, raw_value)) = raw.split_once('=') else {
        // The text may be a value on its own, so it is not repeated.
        return Err(bad_set(
            "",
            "expected `<key>=<value>`, such as `--set test.budget=10s`",
        ));
    };
    let key = raw_key.trim();
    if key.is_empty() {
        return Err(bad_set(key, "key before `=` is empty"));
    }
    let segments = split_key(key).map_err(|why| bad_set(key, &why))?;
    validate_key(key, &segments)?;
    let value = parse_value(raw, key, raw_value)?;
    let source = Source::Flag {
        flag: format!("--set {raw}"),
    };
    insert_value(root, &segments, value, source);
    Ok(())
}

/// Refuses any `target.<name>.*` entry in the flags layer that names no target declared in the
/// project, includes, extra JSON or local TOML, and strips it so later stages report only `FG2038`.
pub(crate) fn check_target_overrides(
    flags: &mut Node,
    lower_layers: &[Layer],
    faults: &mut Vec<Diagnostic>,
) {
    let Some(top) = flags.table_mut() else {
        return;
    };
    let Some(target_entry) = top.entries.get_mut("target") else {
        return;
    };
    let Some(targets) = target_entry.node.table_mut() else {
        return;
    };
    let mut missing = Vec::new();
    for (name, entry) in &targets.entries {
        let declared = lower_layers.iter().any(|layer| {
            matches!(
                layer.kind,
                LayerKind::Project | LayerKind::Include | LayerKind::Extra | LayerKind::Local
            ) && layer.tree.at(&["target", name.as_str()]).is_some()
        });
        if !declared {
            let source_label = first_leaf_source(&entry.node);
            faults.push(Diagnostic::error(
                &codes::config::BAD_SET,
                format!(
                    "`{source_label}`: no target is called `{name}`; `--set` cannot create a target"
                ),
            ));
            missing.push(name.clone());
        }
    }
    for name in missing {
        targets.entries.remove(&name);
    }
    if targets.entries.is_empty() {
        top.entries.remove("target");
    }
}

fn first_leaf_source(node: &Node) -> String {
    if let Some(table) = node.table()
        && let Some(entry) = table.entries.values().next()
    {
        return first_leaf_source(&entry.node);
    }
    match &node.source {
        Source::Flag { flag } => flag.clone(),
        other => other.to_string(),
    }
}

fn validate_key(dotted: &str, segments: &[String]) -> fastgate_diag::Result<()> {
    if let Some(first) = segments.first().map(String::as_str) {
        if MACHINE_SECTIONS.contains(&first) {
            return Err(bad_set(
                dotted,
                &format!("[{first}] belongs to the machine; set it in the global fastgate.toml"),
            ));
        }
        if let Some(new_name) = migrate::canonical_key(dotted)
            && new_name != dotted
        {
            return Err(bad_set(
                dotted,
                &format!("`--set` takes new names only; use `{new_name}`"),
            ));
        }
        if first == "target" {
            if segments.len() == 3 && ALLOWED_TARGET_FIELDS.contains(&segments[2].as_str()) {
                return Ok(());
            }
            return Err(bad_set(
                dotted,
                "`--set` on a target may only change `budget`, `threads` or `timeout` of an existing target",
            ));
        }
        if segments.len() == 6
            && segments[0] == "rust"
            && segments[1] == "test"
            && segments[2] == "profile"
            && segments[3] == "package"
            && !segments[4].is_empty()
            && ALLOWED_PACKAGE_PROFILE_FIELDS.contains(&segments[5].as_str())
        {
            return Ok(());
        }
    }
    if SCOPE_ONLY_KEYS.contains(&dotted) {
        return Err(bad_set(
            dotted,
            &format!("`{dotted}` decides which code is checked; set it in fastgate.toml only"),
        ));
    }
    if ALLOWED_KEYS.contains(&dotted) {
        return Ok(());
    }
    Err(bad_set(
        dotted,
        &format!("`{dotted}` cannot be set with `--set`"),
    ))
}

fn split_key(key: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = key.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if current.is_empty() {
                    return Err(format!("malformed key `{key}`"));
                }
                out.push(std::mem::take(&mut current));
            }
            '"' => {
                if !current.is_empty() {
                    return Err(format!("malformed key `{key}`"));
                }
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '"' {
                        closed = true;
                        break;
                    }
                    current.push(inner);
                }
                if !closed || current.is_empty() {
                    return Err(format!("unterminated quoted segment in `{key}`"));
                }
                if matches!(chars.peek(), Some(ch) if *ch != '.') {
                    return Err(format!("expected `.` after quoted segment in `{key}`"));
                }
            }
            '[' | ']' => return Err(format!("indexed key `{key}` is not supported in `--set`")),
            _ if c.is_whitespace() => return Err(format!("whitespace in key `{key}`")),
            _ => current.push(c),
        }
    }
    if current.is_empty() {
        return Err(format!("malformed key `{key}`"));
    }
    out.push(current);
    Ok(out)
}

fn parse_value(raw: &str, key: &str, raw_value: &str) -> fastgate_diag::Result<Value> {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return Err(bad_set(key, "missing value after `=`"));
    }
    let snippet = format!("v = {trimmed}");
    if let Ok(table) = toml::from_str::<toml::Table>(&snippet)
        && let Some(val) = table.get("v")
    {
        return convert_toml(raw, key, val);
    }
    // Quoted strings, arrays and inline tables that failed TOML parsing are syntax errors, never
    // bare words.
    if trimmed.starts_with(['"', '\'', '[', '{'])
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return Err(bad_set(key, "could not parse its value as TOML"));
    }
    Ok(Value::String(trimmed.to_owned()))
}

fn convert_toml(raw: &str, key: &str, val: &toml::Value) -> fastgate_diag::Result<Value> {
    match val {
        toml::Value::String(s) => Ok(Value::String(s.clone())),
        toml::Value::Integer(n) => Ok(Value::Integer(*n)),
        toml::Value::Float(f) => Ok(Value::Float(*f)),
        toml::Value::Boolean(b) => Ok(Value::Bool(*b)),
        toml::Value::Datetime(d) => Ok(Value::Datetime(d.to_string())),
        toml::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            let source = Source::Flag {
                flag: format!("--set {raw}"),
            };
            for (idx, item) in items.iter().enumerate() {
                let mut node = Node::new(convert_toml(raw, key, item)?, source.clone());
                node.local_index = Some(idx);
                out.push(node);
            }
            Ok(Value::Array(out))
        }
        toml::Value::Table(_) => Err(bad_set(key, "`--set` sets one leaf value, not a table")),
    }
}

fn insert_value(root: &mut Node, segments: &[String], value: Value, source: Source) {
    let mut node = root;
    for (idx, part) in segments.iter().enumerate() {
        let Value::Table(table) = &mut node.value else {
            return;
        };
        let leaf = idx + 1 == segments.len();
        let entry = table.entries.entry(part.clone()).or_insert_with(|| Entry {
            key_source: source.clone(),
            node: Node::new(Value::Table(Table::default()), source.clone()),
        });
        if leaf {
            entry.key_source = source.clone();
            entry.node = Node::new(value, source);
            return;
        }
        node = &mut entry.node;
    }
}

/// Names the refused key and never its value, because a report and the history keep the refusal and
/// the value can hold a secret in a form no name marks: a table, a list or a command line.
fn bad_set(key: &str, why: &str) -> Box<Diagnostic> {
    let flag = if key.is_empty() {
        "`--set`".to_owned()
    } else {
        format!("`--set {key}`")
    };
    Box::new(Diagnostic::error(
        &codes::config::BAD_SET,
        format!("{flag}: {why}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_override_names_its_key_and_never_its_value() {
        for (raw, named) in [
            (
                "target.t.env.API_TOKEN=s3cr3t-value",
                "`--set target.t.env.API_TOKEN`: ",
            ),
            (
                "target.t.env={API_TOKEN=\"s3cr3t-value\"}",
                "`--set target.t.env`: ",
            ),
            (
                "target.t.command=curl -H s3cr3t-value",
                "`--set target.t.command`: ",
            ),
            ("x.list=[\"s3cr3t-value\"]", "`--set x.list`: "),
            ("test.budget={a=\"s3cr3t-value\"}", "`--set test.budget`: "),
            ("test.budget=\"s3cr3t-value", "`--set test.budget`: "),
            ("test.budget=", "`--set test.budget`: "),
            ("=s3cr3t-value", "`--set`: "),
            ("s3cr3t-value", "`--set`: "),
        ] {
            let mut root = Node::new(
                Value::Table(Table::default()),
                Source::Flag {
                    flag: String::new(),
                },
            );
            let refused = apply(&mut root, raw).expect_err(raw);
            assert!(refused.cause.starts_with(named), "{}", refused.cause);
            assert!(!format!("{refused:?}").contains("s3cr3t"), "{refused:?}");
        }
    }
}
