//! Parsing and validating `--set <key>=<value>` overrides for the flags layer.

use crate::config::keys::test_profile::PACKAGE_PROFILE_FIELDS;
use crate::config::load::migrate::{self, numbers};
use crate::config::load::roles::PROJECT_ONLY_RUST_KEYS;
use crate::config::load::{Layer, LayerKind};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};

/// Canonical non-target keys accepted by `--set` (new names only).
const ALLOWED_KEYS: &[&str] = &[
    "general.tier",
    "warnings.project-dir-check",
    "warnings.outside-boundaries",
    "warnings.other-boundary",
    "warnings.unowned-code",
    "warnings.tracked-ignored",
    "warnings.force-include",
    "warnings.ignored-read",
    "warnings.unwatched-folder",
    "warnings.runtime-watch",
    "test.budget",
    "test.fail-fast",
    "test.parallel",
    "lint.parallel",
    "format.parallel",
    "typecheck.parallel",
    "rust.parallel",
    "rust.test.parallel",
    "rust.test.budget",
    "rust.test.build-once",
    "rust.test.one-target",
    "rust.test.share-builds",
    "rust.test.profile.opt-level",
    "rust.test.profile.debug",
    "rust.test.profile.incremental",
    "rust.test.profile.codegen-units",
    "rust.test.profile.split-debuginfo",
    "rust.test.profile.dependencies.opt-level",
    "rust.test.profile.dependencies.debug",
    "rust.test.profile.dependencies.codegen-units",
    "rust.test.profile.dependencies.split-debuginfo",
    "rust.lint.parallel",
    "rust.typecheck.parallel",
    "typescript.parallel",
    "typescript.lint.parallel",
    "typescript.format.parallel",
    "typescript.typecheck.parallel",
    "typescript.typecheck.checker",
    "python.parallel",
    "python.lint.parallel",
    "python.typecheck.parallel",
    "python.typecheck.mypy.incremental",
    "go.parallel",
    "go.test.parallel",
    "go.test.budget",
    "cache.env-mode",
];

/// Machine-only top-level sections refused in `--set` with a targeted message.
const MACHINE_SECTIONS: &[&str] = &["ram", "reserve", "db", "builds", "stores"];

/// Target fields `--set` may override on an existing target.
const ALLOWED_TARGET_FIELDS: &[&str] = &["budget", "parallel", "timeout"];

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
    let mut value = parse_value(raw, key, raw_value)?;
    if key == "reserve.cpu"
        && let Value::Integer(n) = value
    {
        value = Value::String(n.to_string());
    }
    let source = Source::Flag {
        flag: format!("--set {raw}"),
    };
    let path: Vec<&str> = segments.iter().map(String::as_str).collect();
    let node = Node::new(value, source.clone());
    let key_source = source;
    root.put(&path, Entry { key_source, node });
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
        if matches!(
            dotted,
            "reserve.cpu" | "reserve.memory" | "reserve.memory-floor"
        ) {
            return Ok(());
        }
        if MACHINE_SECTIONS.contains(&first) {
            return Err(bad_set(
                dotted,
                &format!("[{first}] belongs to the machine; set it in the global fastgate.toml"),
            ));
        }
        // An old thread number is read as the word it became, because scripts and CI hold it.
        if let [table @ .., last] = segments
            && last == numbers::OLD
            && first != "testing"
            && let Some(new) = migrate::canonical_key(dotted)
        {
            let table = table.iter().cloned();
            let segments: Vec<_> = table.chain([numbers::NEW.to_owned()]).collect();
            return validate_key(&new, &segments);
        }
        if let Some(new_name) = migrate::canonical_key(dotted)
            && ALLOWED_KEYS.contains(&new_name.as_str())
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
                "`--set` on a target may only change `budget`, `parallel` or `timeout` of an existing target",
            ));
        }
        if segments.len() == 6
            && segments[0] == "rust"
            && segments[1] == "test"
            && segments[2] == "profile"
            && segments[3] == "package"
            && !segments[4].is_empty()
            && PACKAGE_PROFILE_FIELDS.contains(&segments[5].as_str())
        {
            return Ok(());
        }
    }
    if PROJECT_ONLY_RUST_KEYS.contains(&dotted) {
        return Err(bad_set(
            dotted,
            &format!(
                "`{dotted}` decides which code is checked; set it in the project's config files only"
            ),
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

pub(in crate::config) fn split_key(key: &str) -> Result<Vec<String>, String> {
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

/// Names the refused key and never its value, because a report and the history keep the refusal and
/// the value can hold a secret in a form no name marks: a table, a list or a command line.
pub(in crate::config) fn bad_set(key: &str, why: &str) -> Box<Diagnostic> {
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
            let mut root = Node::empty_table();
            let refused = apply(&mut root, raw).expect_err(raw);
            assert!(refused.cause.starts_with(named), "{}", refused.cause);
            assert!(!format!("{refused:?}").contains("s3cr3t"), "{refused:?}");
        }
    }
}
