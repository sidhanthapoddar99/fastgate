//! The values of a `[database.<name>]` table and of the global `[db]` that are wrong whatever another
//! layer sets, checked in each layer and again in the merged table, and what the merged table must
//! hold. A fault names its key, so a bad value never reaches Docker or silently skips a hook. Also
//! the project paths a database is built and served from, which select the targets that use it.

use super::values::command_fault;
use crate::config::de::{Sink, Sourced, read};
use crate::config::keys::database::{DatabaseDef, HookDef};
use crate::config::tree::{Node, join_key};
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use std::path::Path;

/// The longest schema name: a copy renames each to `test_<32 hex>`, and the template's own names
/// stay short enough to read in a fault.
const SCHEMA_MAX: usize = 40;

/// The shards a database may spread over.
const SHARDS: std::ops::RangeInclusive<u16> = 1..=16;

/// The connection limits a server may have.
const CONNECTIONS: std::ops::RangeInclusive<u32> = 10..=10_000;

/// The connections one case may hold: at least one, and no more than the largest server leaves
/// beside the three connections PostgreSQL keeps for superusers, the target's registration and
/// the broker's own.
const PER_CASE: std::ops::RangeInclusive<u32> = 1..=*CONNECTIONS.end() - 5;

/// Each schema is a plain lowercase name, so a copy's rename and the text check read it as
/// PostgreSQL stores it; none is one PostgreSQL already has or reserves; no two are the same.
pub(super) fn schemas_fault(schemas: &Sourced<Vec<String>>) -> Option<Diagnostic> {
    let bad = schemas.value.iter().find(|s| {
        s.is_empty()
            || s.len() > SCHEMA_MAX
            || s.as_bytes()[0].is_ascii_digit()
            || !s
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    });
    if let Some(bad) = bad {
        return Some(schemas.diagnostic(
            &BAD_VALUE,
            format!(
                "`{bad}` is not a schema name: use lowercase letters, digits and `_`, at most {SCHEMA_MAX} long, not starting with a digit"
            ),
        ));
    }
    if let Some(taken) = schemas.value.iter().find(|s| postgres_schema(s)) {
        return Some(schemas.diagnostic(
            &BAD_VALUE,
            format!(
                "`{taken}` is a schema PostgreSQL already has or reserves: every new database has `public` and `information_schema`, and every name that starts with `pg_` is reserved, so the template's build could not create it; name a schema of the project's own, such as `app`"
            ),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let twice = schemas.value.iter().find(|s| !seen.insert(s.as_str()));
    twice.map(|s| schemas.diagnostic(&BAD_VALUE, format!("`{s}` is named twice")))
}

/// A schema every new PostgreSQL database already has, or a name PostgreSQL keeps for itself:
/// `CREATE SCHEMA` fails for each, so a template that lists one never builds.
fn postgres_schema(name: &str) -> bool {
    matches!(name, "public" | "information_schema") || name.starts_with("pg_")
}

pub(super) fn shards_fault(shards: &Sourced<u16>) -> Option<Diagnostic> {
    range_fault(shards, &SHARDS)
}

pub(super) fn per_case_fault(per_case: &Sourced<u32>) -> Option<Diagnostic> {
    range_fault(per_case, &PER_CASE)
}

fn range_fault<T: PartialOrd + std::fmt::Display>(
    value: &Sourced<T>,
    range: &std::ops::RangeInclusive<T>,
) -> Option<Diagnostic> {
    (!range.contains(&value.value)).then(|| {
        value.diagnostic(
            &BAD_VALUE,
            format!(
                "{} is out of range; use {} to {}",
                value.value,
                range.start(),
                range.end()
            ),
        )
    })
}

/// Each glob compiles in the one path dialect that the broker hashes and selection matches with,
/// so a typo is a fault here, never a hook or an input that silently matches nothing.
pub(super) fn globs_fault(globs: &Sourced<Vec<String>>) -> Option<Diagnostic> {
    globs.value.iter().find_map(|g| {
        fastgate_base::glob::path(g)
            .err()
            .map(|e| globs.diagnostic(&BAD_VALUE, format!("`{g}` is not a glob: {e}")))
    })
}

fn hook_faults(hook: &HookDef) -> Vec<Diagnostic> {
    let command = command_fault(&hook.command).or_else(|| {
        hook.expand.as_ref()?;
        fastgate_base::hook_args::HookArgs::default()
            .expand(&hook.command.value)
            .err()
            .map(|message| hook.command.diagnostic(&BAD_VALUE, message))
    });
    command
        .into_iter()
        .chain(globs_fault(&hook.cases))
        .collect()
}

/// The faults of one layer's `[database]` table: each value read on its own, because a layer may
/// leave a key to another one.
pub(super) fn layer_faults(node: &Node, key: &str) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    let quiet = Sink::default();
    for (name, entry) in node.table().map(|t| &t.entries).into_iter().flatten() {
        let at = join_key(key, name);
        let field = |f: &str| entry.node.at(&[f]).map(|n| (n, join_key(&at, f)));
        if let Some((n, k)) = field("schemas") {
            faults.extend(
                read::<Sourced<Vec<String>>>(n, &k, &quiet).and_then(|s| schemas_fault(&s)),
            );
        }
        if let Some((n, k)) = field("shards") {
            faults.extend(read::<Sourced<u16>>(n, &k, &quiet).and_then(|s| shards_fault(&s)));
        }
        if let Some((n, k)) = field("connections-per-case") {
            faults.extend(read::<Sourced<u32>>(n, &k, &quiet).and_then(|s| per_case_fault(&s)));
        }
        if let Some((n, k)) = field("inputs") {
            faults
                .extend(read::<Sourced<Vec<String>>>(n, &k, &quiet).and_then(|s| globs_fault(&s)));
        }
        if let Some((n, k)) = field("build-template") {
            faults.extend(
                read::<Sourced<Vec<String>>>(n, &k, &quiet).and_then(|c| command_fault(&c)),
            );
        }
        for hook in ["before-rename", "after-copy", "before-drop"] {
            if let Some((n, k)) = field(hook) {
                faults.extend(
                    read::<HookDef>(n, &k, &quiet)
                        .map(|h| hook_faults(&h))
                        .unwrap_or_default(),
                );
            }
        }
    }
    faults
}

/// The faults of one merged `[database.<name>]`: every value check again, and what it must hold.
pub(super) fn merged_faults(def: &Sourced<DatabaseDef>) -> Vec<Diagnostic> {
    let d = &def.value;
    let mut faults: Vec<Diagnostic> = schemas_fault(&d.schemas)
        .into_iter()
        .chain(shards_fault(&d.shards))
        .chain(d.connections_per_case.as_ref().and_then(per_case_fault))
        .chain(globs_fault(&d.inputs))
        .chain(command_fault(&d.build_template))
        .collect();
    for hook in [&d.before_rename, &d.after_copy, &d.before_drop]
        .into_iter()
        .flatten()
    {
        faults.extend(hook_faults(hook));
    }
    if d.inputs.value.is_empty() {
        faults.push(def.diagnostic(
            &BAD_VALUE,
            "names no `inputs`; list the migrations and the script that applies them, so a changed migration builds a new template",
        ));
    }
    faults
}

/// The project paths that build or serve the database: each glob of `inputs` as written, which
/// selection matches as the broker does, and each word of `build-template` and of its hooks that
/// names a path under `root`, the way the database's state hashes a word that names a file. A word
/// may be absolute when it lies under `root`. No file need exist, so the old name of a moved file
/// still matches. Each keeps the place of the key it came from.
pub(super) fn paths(def: &DatabaseDef, root: &Path) -> crate::select::DatabasePaths {
    let place = |key: &Sourced<Vec<String>>| key.source.location(&key.key);
    let pattern = |glob: String, key| {
        Some(crate::select::Pattern {
            glob,
            source: place(key)?,
        })
    };
    let globs = def.inputs.value.iter();
    let globs = globs.filter_map(|glob| pattern(glob.clone(), &def.inputs));
    let hooks = [&def.before_rename, &def.after_copy, &def.before_drop];
    let commands = std::iter::once(&def.build_template)
        .chain(hooks.into_iter().flatten().map(|hook| &hook.command));
    let mut files: Vec<crate::select::Pattern> = Vec::new();
    for command in commands {
        let named = command
            .value
            .iter()
            .filter_map(|word| project_path(root, word));
        for file in named.filter_map(|path| pattern(path, command)) {
            if !files.iter().any(|known| known.glob == file.glob) {
                files.push(file);
            }
        }
    }
    crate::select::DatabasePaths {
        globs: globs.collect(),
        files,
    }
}

/// `word` as a path relative to `root` with `/` between its folders, its `.` components and each
/// `..` with the folder before it removed, or `None` when it names no path under `root`. An
/// absolute word counts when its components start with those of `root`.
fn project_path(root: &Path, word: &str) -> Option<String> {
    use std::path::Component;
    let path = Path::new(word);
    let rest = match path.is_absolute() {
        true => path.strip_prefix(root).ok()?,
        false => path,
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in rest.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The faults of the global `[db]`: the connection limit's range, Docker's size form for the caps,
/// and an idle limit of at least a minute.
pub(super) fn db_section_faults(node: &Node) -> Vec<Diagnostic> {
    let quiet = Sink::default();
    let mut faults = Vec::new();
    let at = |f: &str| node.at(&[f]).map(|n| (n, join_key("db", f)));
    if let Some((n, k)) = at("max-connections") {
        let read = read::<Sourced<u32>>(n, &k, &quiet);
        faults.extend(read.and_then(|v| range_fault(&v, &CONNECTIONS)));
    }
    for size in ["memory", "tmpfs"] {
        if let Some((n, k)) = at(size)
            && let Some(v) = read::<Sourced<String>>(n, &k, &quiet)
            && !docker_size(&v.value)
        {
            faults.push(v.diagnostic(
                &BAD_VALUE,
                format!(
                    "`{}` is not a size; use a number and a unit, such as `3g` or `512m`",
                    v.value
                ),
            ));
        }
    }
    if let Some((n, k)) = at("idle-stop-minutes")
        && let Some(v) = read::<Sourced<u32>>(n, &k, &quiet)
        && v.value == 0
    {
        faults.push(v.diagnostic(&BAD_VALUE, "is 0; use at least 1"));
    }
    faults
}

/// A size as Docker reads it: digits, then one of `b`, `k`, `m` or `g`.
fn docker_size(text: &str) -> bool {
    let digits = text.trim_end_matches(['b', 'k', 'm', 'g']);
    text.len() == digits.len() + 1
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits != "0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sourced<T>(v: T) -> Sourced<T> {
        Sourced {
            value: v,
            source: crate::config::tree::source::Source::Default,
            key: "database.d.x".into(),
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn expanded_hook_rejects_misspelled_arguments_and_dynamic_programs() {
        use crate::config::keys::database::HookExpansion;
        for words in [
            ["{schema}", "arg"],
            ["run", "{owner_pid}"],
            ["run", "{url}"],
            ["run", "{schema"],
        ] {
            let mut hook = HookDef {
                command: sourced(strings(&words)),
                expand: None,
                cases: sourced(vec![]),
            };
            assert!(hook_faults(&hook).is_empty());
            hook.expand = Some(HookExpansion::Copy);
            assert_eq!(hook_faults(&hook).len(), 1, "{words:?}");
            hook.command.value = strings(&["run", "{{literal}", "{owner-pid}", "{schema}"]);
            assert!(hook_faults(&hook).is_empty());
        }
    }

    #[test]
    fn schema_names_shards_globs_and_sizes_are_checked() {
        assert!(schemas_fault(&sourced(strings(&["test_template", "t2"]))).is_none());
        for bad in [&["Test"][..], &["9x"], &[""], &["a-b"], &["a", "a"]] {
            assert!(schemas_fault(&sourced(strings(bad))).is_some(), "{bad:?}");
        }
        assert!(shards_fault(&sourced(1)).is_none());
        assert!(shards_fault(&sourced(0)).is_some());
        assert!(shards_fault(&sourced(17)).is_some());
        assert!(globs_fault(&sourced(strings(&["canvas::*"]))).is_none());
        assert!(globs_fault(&sourced(strings(&["a[b"]))).is_some());
        assert!(docker_size("3g") && docker_size("512m"));
        for bad in ["3", "g", "3gb", "0g", "-1g", "3G"] {
            assert!(!docker_size(bad), "{bad}");
        }
    }

    /// A case may hold from one connection to all a server of the most connections leaves it.
    #[test]
    fn connections_per_case_is_checked() {
        for (per_case, ok) in [(1, true), (9_995, true), (0, false), (9_996, false)] {
            assert_eq!(
                per_case_fault(&sourced(per_case)).is_none(),
                ok,
                "{per_case}"
            );
        }
    }
}
