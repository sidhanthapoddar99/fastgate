//! Pre-write safety verification for `fastgate config migrate`.
//!
//! Independently proves three invariants before any file is written:
//! 1. Semantic equivalence: old and new files normalize to identical settings with no `FG2033`.
//! 2. Comment preservation: every comment of the old text appears in the new text in the same count
//!    (and any leading UTF-8 BOM stays intact).
//! 3. Untouched-line preservation: every line holding no old key, old header, or moved attached
//!    comment appears byte-for-byte identically and in the same order.

use super::rules::{
    destination_tables_and_prefixes, is_empty_old_table, manual_moves, must_open_inline, path_eq,
    rename_of,
};
use super::scan::{Doc, Section, extract_comments, scan, split_lines, strip_bom};
use crate::config::load::migrate::normalize_standalone;
use crate::config::tree::{Node, Value, toml_doc};
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Runs all three pre-write checks on `(old_text, new_text)`. If any check fails, returns an error
/// diagnostic listing the old keys to move by hand so nothing is written.
pub(super) fn verify_migration(
    old_text: &str,
    new_text: &str,
    is_global: bool,
    shown: &Path,
) -> Result<(), Vec<Diagnostic>> {
    let (old_bom, old_body) = strip_bom(old_text);
    let (new_bom, new_body) = strip_bom(new_text);
    let old_doc = scan(old_body);
    let moves = manual_moves(&old_doc, is_global);

    verify_equivalence(old_text, new_text, is_global, shown, &moves)?;
    if old_bom != new_bom {
        return Err(vec![manual_error(
            shown,
            "the UTF-8 BOM changed during migration",
            &moves,
        )]);
    }
    verify_comments(old_body, new_body, shown, &moves)?;
    verify_untouched_lines(&old_doc, new_body, is_global, shown, &moves)?;
    Ok(())
}

fn verify_equivalence(
    old_text: &str,
    new_text: &str,
    is_global: bool,
    shown: &Path,
    moves: &[String],
) -> Result<(), Vec<Diagnostic>> {
    let old_tree = parse_and_normalize(old_text, is_global, shown, false, moves)?;
    let new_tree = parse_and_normalize(new_text, is_global, shown, true, moves)?;
    if canonical_value(&old_tree) != canonical_value(&new_tree) {
        return Err(vec![manual_error(
            shown,
            "migrated text produced different effective settings",
            moves,
        )]);
    }
    Ok(())
}

fn parse_and_normalize(
    text: &str,
    is_global: bool,
    shown: &Path,
    forbid_warnings: bool,
    moves: &[String],
) -> Result<Node, Vec<Diagnostic>> {
    let (mut tree, parse_faults) = toml_doc::parse_partial(text, shown).map_err(|_| {
        vec![manual_error(
            shown,
            "migrated text did not parse as valid TOML",
            moves,
        )]
    })?;
    if !parse_faults.is_empty() {
        return Err(vec![manual_error(
            shown,
            "migrated text had TOML parse faults",
            moves,
        )]);
    }
    let (norm_faults, warnings) = normalize_standalone(&mut tree, is_global);
    if !norm_faults.is_empty() {
        return Err(vec![manual_error(
            shown,
            "migrated text had config normalization faults",
            moves,
        )]);
    }
    if forbid_warnings && !warnings.is_empty() {
        return Err(vec![manual_error(
            shown,
            "migrating left deprecated keys behind",
            moves,
        )]);
    }
    Ok(tree)
}

fn verify_comments(
    old_body: &str,
    new_body: &str,
    shown: &Path,
    moves: &[String],
) -> Result<(), Vec<Diagnostic>> {
    let old_counts = comment_counts(old_body);
    let new_counts = comment_counts(new_body);
    if old_counts != new_counts {
        return Err(vec![manual_error(
            shown,
            "migrating changed or dropped comments",
            moves,
        )]);
    }
    Ok(())
}

fn comment_counts(body: &str) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for comment in extract_comments(body) {
        *counts.entry(comment).or_insert(0) += 1;
    }
    counts
}

fn verify_untouched_lines(
    old_doc: &Doc<'_>,
    new_body: &str,
    is_global: bool,
    shown: &Path,
    moves: &[String],
) -> Result<(), Vec<Diagnostic>> {
    let allowed = movable_or_old_lines(old_doc, is_global);
    let new_lines = split_lines(new_body);
    let old_eof_no_nl = !old_doc.src.ends_with('\n');
    let last_old_idx = old_doc.lines.len().saturating_sub(1);
    let mut pos = 0usize;
    for (idx, old_line) in old_doc.lines.iter().enumerate() {
        if allowed.contains(&idx) {
            continue;
        }
        let allow_cr_append = old_eof_no_nl && idx == last_old_idx;
        let found = find_matching_line(&new_lines, pos, old_line.text, allow_cr_append);
        let Some(next) = found else {
            return Err(vec![manual_error(
                shown,
                &format!("untouched line {} changed or moved out of order", idx + 1),
                moves,
            )]);
        };
        pos = next + 1;
    }
    Ok(())
}

fn find_matching_line(
    new_lines: &[super::scan::Line<'_>],
    start: usize,
    expected: &str,
    allow_cr_append: bool,
) -> Option<usize> {
    for (offset, candidate) in new_lines[start..].iter().enumerate() {
        if candidate.text == expected {
            return Some(start + offset);
        }
        if allow_cr_append && candidate.text.strip_suffix('\r') == Some(expected) {
            return Some(start + offset);
        }
    }
    None
}

fn movable_or_old_lines(doc: &Doc<'_>, is_global: bool) -> BTreeSet<usize> {
    let (_, dest_prefixes) = destination_tables_and_prefixes(doc, is_global);
    let mut marked = BTreeSet::new();
    for sec in &doc.sections {
        mark_section_lines(doc, sec, is_global, &dest_prefixes, &mut marked);
    }
    marked
}

fn mark_section_lines(
    doc: &Doc<'_>,
    sec: &Section,
    is_global: bool,
    dest_prefixes: &BTreeSet<Vec<String>>,
    marked: &mut BTreeSet<usize>,
) {
    let floor = sec.header.as_ref().map_or(0, |h| h.line_idx + 1);
    let all_stmts_touched = !sec.stmts.is_empty()
        && sec.stmts.iter().all(|stmt| {
            rename_of(&stmt.full_path, is_global).is_some()
                || path_eq(&stmt.full_path, &["testing"])
                || must_open_inline(stmt, is_global, dest_prefixes)
        });
    if let Some(header) = &sec.header
        && !header.is_array
    {
        if path_eq(&header.path, &["testing"]) {
            marked.insert(header.line_idx);
        } else if sec.stmts.is_empty() && is_empty_old_table(&header.path, is_global) {
            // Empty old table: only the header line changes; its comments stay in place.
            marked.insert(header.line_idx);
        } else if all_stmts_touched {
            marked.insert(header.line_idx);
            mark_leading_comments(doc, header.line_idx, 0, marked);
        }
    }
    for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
        let touched = rename_of(&stmt.full_path, is_global).is_some()
            || path_eq(&stmt.full_path, &["testing"])
            || must_open_inline(stmt, is_global, dest_prefixes);
        if !touched {
            continue;
        }
        for line_idx in stmt.first_line..=stmt.last_line {
            marked.insert(line_idx);
        }
        let prev_end = if stmt_idx == 0 {
            floor
        } else {
            sec.stmts[stmt_idx - 1].last_line + 1
        };
        mark_leading_comments(doc, stmt.first_line, prev_end, marked);
    }
}

fn mark_leading_comments(
    doc: &Doc<'_>,
    target_line: usize,
    floor: usize,
    marked: &mut BTreeSet<usize>,
) {
    let mut idx = target_line;
    while idx > floor {
        idx -= 1;
        if doc.lines[idx].is_comment_only() {
            marked.insert(idx);
        } else {
            break;
        }
    }
}

fn manual_error(shown: &Path, reason: &str, moves: &[String]) -> Diagnostic {
    let mut diag = Diagnostic::error(
        &codes::cli::INTERNAL,
        format!(
            "cannot safely migrate {} ({reason}); nothing was written; move these keys by hand",
            shown.display()
        ),
    );
    for item in moves {
        diag = diag.note(format!("move by hand: {item}"));
    }
    diag
}

fn canonical_value(node: &Node) -> serde_json::Value {
    match &node.value {
        Value::String(s) => serde_json::json!(s),
        Value::Integer(n) => serde_json::json!(n),
        Value::Float(f) => serde_json::json!(f),
        Value::Bool(b) => serde_json::json!(b),
        Value::Datetime(d) => serde_json::json!(d),
        Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(canonical_value).collect())
        }
        Value::Table(t) => {
            let ordered: BTreeMap<String, serde_json::Value> = t
                .entries
                .iter()
                .map(|(k, e)| (k.clone(), canonical_value(&e.node)))
                .collect();
            serde_json::Value::Object(ordered.into_iter().collect())
        }
    }
}
