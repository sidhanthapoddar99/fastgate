//! Shared classification of old config keys, headers, and manual migration descriptions.

use super::scan::{Doc, InlineEntry, InlineTableInfo, Stmt};
use crate::config::load::migrate::{EMPTY_TABLES, RENAMES};
use std::collections::BTreeSet;

/// Maps an old full key path to its new canonical full key path, when one exists.
pub(super) fn rename_of(path: &[String], is_global: bool) -> Option<Vec<String>> {
    if path.first().map(String::as_str) == Some("testing") && path.len() >= 2 {
        let mut out = Vec::with_capacity(path.len());
        out.push("test".to_owned());
        out.extend(path[1..].iter().cloned());
        return Some(out);
    }
    for r in RENAMES {
        let applies = if is_global { r.in_global } else { r.in_project };
        if applies && path_eq(path, r.old) {
            return Some(r.new.iter().map(|&s| s.to_owned()).collect());
        }
    }
    None
}

/// Whether `path` names an old table that produces a deprecation warning when empty.
pub(super) fn is_empty_old_table(path: &[String], is_global: bool) -> bool {
    if path_eq(path, &["testing"]) {
        return true;
    }
    EMPTY_TABLES.iter().any(|empty| {
        let applies = if is_global {
            empty.in_global
        } else {
            empty.in_project
        };
        applies && path_eq(path, empty.path)
    })
}

/// Default replacement table for an empty old table, used when its comments would otherwise fall
/// under a preceding unrelated table.
pub(super) fn empty_old_table_replacement(path: &[String], is_global: bool) -> Option<Vec<String>> {
    if path_eq(path, &["testing"]) || path_eq(path, &["defaults"]) {
        return Some(vec!["test".to_owned()]);
    }
    if path_eq(path, &["project"]) {
        return Some(vec!["general".to_owned()]);
    }
    if path_eq(path, &["rust", "test-profile"]) {
        return Some(vec![
            "rust".to_owned(),
            "test".to_owned(),
            "profile".to_owned(),
        ]);
    }
    if is_global && path_eq(path, &["builds"]) {
        return Some(vec!["ram".to_owned()]);
    }
    None
}

/// Whether `path` equals a static slice of segment names.
pub(super) fn path_eq(path: &[String], expected: &[&str]) -> bool {
    path.len() == expected.len() && path.iter().zip(expected).all(|(a, b)| a == b)
}

/// Formats a TOML key path as dotted text, quoting segments that are not bare keys.
pub(super) fn format_path(path: &[String]) -> String {
    path.iter()
        .map(|seg| format_segment(seg))
        .collect::<Vec<_>>()
        .join(".")
}

/// Formats a single TOML key segment.
pub(super) fn format_segment(seg: &str) -> String {
    let bare = !seg.is_empty()
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if bare {
        seg.to_owned()
    } else {
        format!("\"{}\"", seg.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// Whether `info` contains any old key or empty old subtable recursively.
pub(super) fn inline_contains_old(info: &InlineTableInfo, is_global: bool) -> bool {
    info.entries.iter().any(|e| {
        rename_of(&e.full_path, is_global).is_some()
            || e.nested.as_ref().is_some_and(|n| {
                (n.entries.is_empty() && is_empty_old_table(&e.full_path, is_global))
                    || inline_contains_old(n, is_global)
            })
    })
}

/// Collects every destination table path (and its non-empty parent prefixes) targeted by old keys in
/// `doc`.
pub(super) fn destination_tables_and_prefixes(
    doc: &Doc<'_>,
    is_global: bool,
) -> (BTreeSet<Vec<String>>, BTreeSet<Vec<String>>) {
    let mut dests = BTreeSet::new();
    for sec in &doc.sections {
        for stmt in &sec.stmts {
            collect_stmt_dests(stmt, is_global, &mut dests);
        }
    }
    let mut prefixes = BTreeSet::new();
    for dst in &dests {
        for len in 1..=dst.len() {
            prefixes.insert(dst[..len].to_vec());
        }
    }
    (dests, prefixes)
}

fn collect_stmt_dests(stmt: &Stmt, is_global: bool, dests: &mut BTreeSet<Vec<String>>) {
    if let Some(dst) = rename_of(&stmt.full_path, is_global)
        && dst.len() >= 2
    {
        dests.insert(dst[..dst.len() - 1].to_vec());
    }
    if let Some(info) = &stmt.inline_table {
        collect_inline_dests(info, is_global, dests);
    }
}

fn collect_inline_dests(
    info: &InlineTableInfo,
    is_global: bool,
    dests: &mut BTreeSet<Vec<String>>,
) {
    for entry in &info.entries {
        if let Some(dst) = rename_of(&entry.full_path, is_global)
            && dst.len() >= 2
        {
            dests.insert(dst[..dst.len() - 1].to_vec());
        }
        if let Some(nested) = &entry.nested {
            collect_inline_dests(nested, is_global, dests);
        }
    }
}

/// Whether an inline table statement must be opened into standard table syntax.
pub(super) fn must_open_inline(
    stmt: &Stmt,
    is_global: bool,
    dest_prefixes: &BTreeSet<Vec<String>>,
) -> bool {
    let Some(info) = &stmt.inline_table else {
        return false;
    };
    if path_eq(&stmt.full_path, &["testing"]) {
        return dest_prefixes.contains(&vec!["test".to_owned()]);
    }
    if info.entries.is_empty() && is_empty_old_table(&stmt.full_path, is_global) {
        return true;
    }
    inline_contains_old(info, is_global) || dest_prefixes.contains(&stmt.full_path)
}

/// Lists every old key or old header found in `doc` as human-readable manual migration instructions.
pub(super) fn manual_moves(doc: &Doc<'_>, is_global: bool) -> Vec<String> {
    let mut moves = Vec::new();
    for sec in &doc.sections {
        if let Some(header) = &sec.header
            && !header.is_array
        {
            if path_eq(&header.path, &["testing"]) {
                moves.push("[testing] -> [test]".to_owned());
            } else if sec.stmts.is_empty() && is_empty_old_table(&header.path, is_global) {
                moves.push(format!("remove empty `[{}]`", format_path(&header.path)));
            }
        }
        for stmt in &sec.stmts {
            collect_manual_stmt(stmt, is_global, &mut moves);
        }
    }
    moves
}

fn collect_manual_stmt(stmt: &Stmt, is_global: bool, moves: &mut Vec<String>) {
    if let Some(dst) = rename_of(&stmt.full_path, is_global) {
        moves.push(format!(
            "{} -> {}",
            format_path(&stmt.full_path),
            format_path(&dst)
        ));
        return;
    }
    if path_eq(&stmt.full_path, &["testing"]) {
        moves.push("testing -> test".to_owned());
        return;
    }
    if let Some(info) = &stmt.inline_table {
        if info.entries.is_empty() && is_empty_old_table(&stmt.full_path, is_global) {
            moves.push(format!("remove empty `{}`", format_path(&stmt.full_path)));
        } else {
            collect_manual_inline(&info.entries, is_global, moves);
        }
    }
}

fn collect_manual_inline(entries: &[InlineEntry], is_global: bool, moves: &mut Vec<String>) {
    for entry in entries {
        if let Some(dst) = rename_of(&entry.full_path, is_global) {
            moves.push(format!(
                "{} -> {}",
                format_path(&entry.full_path),
                format_path(&dst)
            ));
        } else if let Some(nested) = &entry.nested {
            if nested.entries.is_empty() && is_empty_old_table(&entry.full_path, is_global) {
                moves.push(format!("remove empty `{}`", format_path(&entry.full_path)));
            } else {
                collect_manual_inline(&nested.entries, is_global, moves);
            }
        }
    }
}
