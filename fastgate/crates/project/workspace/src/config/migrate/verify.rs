//! Pre-write safety verification for `fastgate config migrate`.
//!
//! Independently proves four invariants before any file is written:
//! 1. Semantic equivalence: old and new files normalize to identical settings with no `FG2033`.
//! 2. Comment preservation: every comment of the old text appears in the new text in the same count
//!    (and any leading UTF-8 BOM stays intact).
//! 3. Untouched-line preservation: every line holding no old key, old header, or moved attached
//!    comment appears byte-for-byte identically and in the same order.
//! 4. Comment table ownership: no comment changes the table it stands in, apart from an old table's
//!    or old key's own comments, and no unrelated table gains comments.

use super::rules::{
    destination_tables_and_prefixes, empty_old_table_replacement, is_empty_old_table, manual_moves,
    must_open_inline, path_eq, rename_of,
};
use super::scan::{
    Doc, Section, extract_comments, extract_comments_with_lines, scan, section_body_end,
    split_lines, strip_bom,
};
use crate::config::load::migrate::normalize_standalone;
use crate::config::tree::{Node, Value, toml_doc};
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Runs all pre-write checks on `(old_text, new_text)`. If any check fails, returns an error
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
    verify_comment_tables(&old_doc, new_body, is_global, shown, &moves)?;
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TableId {
    Root,
    Table(Vec<String>),
    Array(Vec<String>, usize),
}

fn verify_comment_tables(
    old_doc: &Doc<'_>,
    new_body: &str,
    is_global: bool,
    shown: &Path,
    moves: &[String],
) -> Result<(), Vec<Diagnostic>> {
    let new_doc = scan(new_body);
    let old_owners = line_table_owners(old_doc);
    let new_owners = line_table_owners(&new_doc);
    let movable_lines = movable_or_old_lines(old_doc, is_global);
    let allowed_receivers = allowed_comment_receivers(old_doc, is_global);
    let leading_extra = allowed_leading_comment_landings(old_doc, is_global);

    let mut old_fixed: BTreeMap<(TableId, &str), usize> = BTreeMap::new();
    for (line_idx, text) in extract_comments_with_lines(old_doc.src, &old_doc.lines) {
        if movable_lines.contains(&line_idx) {
            continue;
        }
        let owner = old_owners[line_idx].clone();
        *old_fixed.entry((owner, text)).or_insert(0) += 1;
    }

    let mut new_all: BTreeMap<(TableId, &str), usize> = BTreeMap::new();
    for (line_idx, text) in extract_comments_with_lines(new_doc.src, &new_doc.lines) {
        let owner = new_owners[line_idx].clone();
        *new_all.entry((owner, text)).or_insert(0) += 1;
    }

    for (key, &old_count) in &old_fixed {
        let new_count = new_all.get(key).copied().unwrap_or(0);
        if new_count < old_count {
            return Err(vec![manual_error(
                shown,
                &format!("comment `{}` changed the table it stands in", key.1),
                moves,
            )]);
        }
    }
    for (key, &new_count) in &new_all {
        if allowed_receivers.contains(&key.0) {
            continue;
        }
        let old_count = old_fixed.get(key).copied().unwrap_or(0);
        let extra = leading_extra.get(key).copied().unwrap_or(0);
        if new_count > old_count + extra {
            return Err(vec![manual_error(
                shown,
                &format!("comment `{}` moved into an unrelated table", key.1),
                moves,
            )]);
        }
    }
    Ok(())
}

fn section_table_ids(doc: &Doc<'_>) -> Vec<TableId> {
    let mut array_counts: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    let mut sec_ids: Vec<TableId> = Vec::with_capacity(doc.sections.len());
    for sec in &doc.sections {
        let id = match &sec.header {
            None => TableId::Root,
            Some(h) if h.is_array => {
                let n = array_counts.entry(h.path.clone()).or_insert(0);
                let id = TableId::Array(h.path.clone(), *n);
                *n += 1;
                id
            }
            Some(h) => TableId::Table(h.path.clone()),
        };
        sec_ids.push(id);
    }
    sec_ids
}

fn section_is_old(sec: &Section, is_global: bool, dest_prefixes: &BTreeSet<Vec<String>>) -> bool {
    let Some(header) = &sec.header else {
        return false;
    };
    if header.is_array {
        return false;
    }
    let all_stmts_touched = !sec.stmts.is_empty()
        && sec.stmts.iter().all(|stmt| {
            rename_of(&stmt.full_path, is_global).is_some()
                || path_eq(&stmt.full_path, &["testing"])
                || must_open_inline(stmt, is_global, dest_prefixes)
        });
    path_eq(&header.path, &["testing"])
        || (sec.stmts.is_empty() && is_empty_old_table(&header.path, is_global))
        || all_stmts_touched
}

/// Comments standing directly above an old section header that may be removed stay in place, so
/// they can land in the nearest surviving preceding or following table.
fn allowed_leading_comment_landings<'a>(
    old_doc: &Doc<'a>,
    is_global: bool,
) -> BTreeMap<(TableId, &'a str), usize> {
    let (_, dest_prefixes) = destination_tables_and_prefixes(old_doc, is_global);
    let sec_ids = section_table_ids(old_doc);
    let is_old: Vec<bool> = old_doc
        .sections
        .iter()
        .map(|sec| section_is_old(sec, is_global, &dest_prefixes))
        .collect();
    let comments_by_line: BTreeMap<usize, &'a str> =
        extract_comments_with_lines(old_doc.src, &old_doc.lines)
            .into_iter()
            .collect();
    let mut allowed: BTreeMap<(TableId, &'a str), usize> = BTreeMap::new();
    for (sec_idx, sec) in old_doc.sections.iter().enumerate() {
        if !is_old[sec_idx] {
            continue;
        }
        let Some(header) = &sec.header else {
            continue;
        };
        let mut leading = BTreeSet::new();
        mark_leading_comments(old_doc, header.line_idx, 0, &mut leading);
        if leading.is_empty() {
            continue;
        }
        let prev_kept = (0..sec_idx)
            .rev()
            .find(|&i| !is_old[i])
            .map(|i| sec_ids[i].clone())
            .unwrap_or(TableId::Root);
        let next_kept = ((sec_idx + 1)..old_doc.sections.len())
            .find(|&i| !is_old[i])
            .map(|i| sec_ids[i].clone());
        for line_idx in leading {
            let Some(&text) = comments_by_line.get(&line_idx) else {
                continue;
            };
            *allowed.entry((prev_kept.clone(), text)).or_insert(0) += 1;
            if let Some(ref next) = next_kept
                && next != &prev_kept
            {
                *allowed.entry((next.clone(), text)).or_insert(0) += 1;
            }
        }
    }
    allowed
}

fn line_table_owners(doc: &Doc<'_>) -> Vec<TableId> {
    let mut owners = vec![TableId::Root; doc.lines.len()];
    let sec_ids = section_table_ids(doc);
    for (sec_idx, sec) in doc.sections.iter().enumerate() {
        let body_end = section_body_end(doc, sec);
        for owner in &mut owners[sec.line_start..body_end.min(doc.lines.len())] {
            *owner = sec_ids[sec_idx].clone();
        }
        if body_end < sec.line_end && sec_idx + 1 < sec_ids.len() {
            for owner in &mut owners[body_end..sec.line_end.min(doc.lines.len())] {
                *owner = sec_ids[sec_idx + 1].clone();
            }
        }
    }
    owners
}

fn allowed_comment_receivers(old_doc: &Doc<'_>, is_global: bool) -> BTreeSet<TableId> {
    let (dests, dest_prefixes) = destination_tables_and_prefixes(old_doc, is_global);
    let mut allowed = BTreeSet::new();
    allowed.insert(TableId::Root);
    for dst in dests {
        allowed.insert(TableId::Table(dst));
    }
    for sec in &old_doc.sections {
        if let Some(header) = &sec.header
            && !header.is_array
            && let Some(dst) = empty_old_table_replacement(&header.path, is_global)
        {
            allowed.insert(TableId::Table(dst));
            if path_eq(&header.path, &["defaults"]) {
                allowed.insert(TableId::Table(vec!["general".to_owned()]));
            }
        }
        for stmt in &sec.stmts {
            if must_open_inline(stmt, is_global, &dest_prefixes) {
                allowed.insert(TableId::Table(stmt.full_path.clone()));
            }
        }
        if sec.header.as_ref().is_some_and(|h| !h.is_array)
            && sec
                .stmts
                .iter()
                .any(|s| rename_of(&s.full_path, is_global).is_some())
            && let Some(h) = &sec.header
        {
            allowed.insert(TableId::Table(h.path.clone()));
        }
    }
    allowed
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
    let body_end = section_body_end(doc, sec);
    let all_stmts_touched = !sec.stmts.is_empty()
        && sec.stmts.iter().all(|stmt| {
            rename_of(&stmt.full_path, is_global).is_some()
                || path_eq(&stmt.full_path, &["testing"])
                || must_open_inline(stmt, is_global, dest_prefixes)
        });
    if let Some(header) = &sec.header
        && !header.is_array
    {
        let old_section = path_eq(&header.path, &["testing"])
            || (sec.stmts.is_empty() && is_empty_old_table(&header.path, is_global))
            || all_stmts_touched;
        if old_section {
            marked.insert(header.line_idx);
            mark_leading_comments(doc, header.line_idx, 0, marked);
            mark_comments_in_range(doc, floor, body_end, marked);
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

fn mark_comments_in_range(doc: &Doc<'_>, start: usize, end: usize, marked: &mut BTreeSet<usize>) {
    for (idx, line) in doc.lines.iter().enumerate().take(end).skip(start) {
        if line.is_comment_only() {
            marked.insert(idx);
        }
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
                .filter_map(|(k, e)| {
                    let v = canonical_value(&e.node);
                    if matches!(&v, serde_json::Value::Object(map) if map.is_empty()) {
                        None
                    } else {
                        Some((k.clone(), v))
                    }
                })
                .collect();
            serde_json::Value::Object(ordered.into_iter().collect())
        }
    }
}
