//! Byte-range TOML rewriter for `fastgate config migrate`.
//!
//! Uses the TOML parser only to validate syntax and locate exact byte ranges of headers, keys,
//! values, and comments, then changes the fewest bytes needed so untouched lines, comments, line
//! endings, and any leading UTF-8 BOM stay intact.

use super::emit;
use super::rules::{
    destination_tables_and_prefixes, empty_old_table_replacement, format_path, format_segment,
    inline_contains_old, is_empty_old_table, manual_moves, must_open_inline, path_eq, rename_of,
};
use super::scan::{
    Doc, InlineEntry, InlineTableInfo, Section, default_eol, scan, section_body_end, strip_bom,
};
use crate::config::load::migrate::RENAMES;
use crate::config::tree::{Node, Value, toml_doc};
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Rewrites `raw` from old config keys to new tables using minimal byte-range edits.
/// Returns `Err` on invalid TOML (`FG2003`), old/new collisions (`FG2034`), or a non-table value
/// blocking a migration path (`FG2011`).
pub(super) fn rewrite_toml(
    raw: &str,
    is_global: bool,
    display_path: &str,
) -> Result<String, Vec<Diagnostic>> {
    let (has_bom, body) = strip_bom(raw);
    let (tree, parse_faults) = toml_doc::parse_partial(body, Path::new(display_path))?;
    if !parse_faults.is_empty() {
        return Err(parse_faults);
    }
    check_conflicts(&tree, is_global, display_path)?;
    let doc = scan(body);
    if manual_moves(&doc, is_global).is_empty() {
        return Ok(raw.to_owned());
    }
    let eol = default_eol(body);
    let plan = Plan::build(&doc, is_global);
    let rewritten_body = emit::apply(&doc, &plan, eol);
    if has_bom {
        Ok(format!("\u{feff}{rewritten_body}"))
    } else {
        Ok(rewritten_body)
    }
}

fn check_conflicts(
    tree: &Node,
    is_global: bool,
    display_path: &str,
) -> Result<(), Vec<Diagnostic>> {
    let mut faults = Vec::new();
    if tree.at(&["testing"]).is_some() && tree.at(&["test"]).is_some() {
        faults.push(Diagnostic::error(
            &codes::config::DUPLICATE_KEY,
            format!(
                "`[test]` and `[testing]` are both set in {display_path}; keep one before migrating"
            ),
        ));
    }
    for r in RENAMES {
        let applies = if is_global { r.in_global } else { r.in_project };
        if !applies {
            continue;
        }
        if tree.at(r.old).is_none() {
            continue;
        }
        check_table_parents(tree, r.old, display_path, &mut faults);
        check_table_parents(tree, r.new, display_path, &mut faults);
        let collides_new = tree.at(r.new).is_some();
        let collides_testing = r.new.first() == Some(&"test") && {
            let mut via_testing = vec!["testing"];
            via_testing.extend_from_slice(&r.new[1..]);
            tree.at(&via_testing).is_some()
        };
        if collides_new || collides_testing {
            faults.push(Diagnostic::error(
                &codes::config::DUPLICATE_KEY,
                format!(
                    "`{}` is set twice in {display_path}: as `{}` and as `{}`; keep one before migrating",
                    r.new_dotted, r.old_dotted, r.new_dotted
                ),
            ));
        }
    }
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults)
    }
}

fn check_table_parents(
    tree: &Node,
    path: &[&str],
    display_path: &str,
    faults: &mut Vec<Diagnostic>,
) {
    let Some((_, parents)) = path.split_last() else {
        return;
    };
    let mut cur = tree;
    for (depth, &seg) in parents.iter().enumerate() {
        let Some(next) = cur.table().and_then(|t| t.get(seg)) else {
            return;
        };
        if !matches!(next.value, Value::Table(_)) {
            let dotted = parents[..=depth].join(".");
            let msg =
                format!("`{dotted}` in {display_path} is not a table; correct it before migrating");
            if !faults.iter().any(|d| d.cause == msg) {
                faults.push(Diagnostic::error(&codes::config::WRONG_TYPE, msg));
            }
            return;
        }
        cur = next;
    }
}

#[derive(Clone)]
pub(super) enum HeaderAction {
    Keep,
    RenameInPlace(Vec<String>),
    RemoveKeepComments,
    RemoveMoveComments(Vec<String>),
}

#[derive(Clone)]
pub(super) enum StmtAction {
    Keep,
    RenameKeyInPlace(String),
    MoveToTable {
        dst_table: Vec<String>,
        dst_leaf: String,
    },
    OpenInline,
}

pub(super) struct DottedHome {
    pub last_line: usize,
    pub rel_prefix: Vec<String>,
}

pub(super) struct Plan {
    pub header_actions: Vec<HeaderAction>,
    pub stmt_actions: Vec<Vec<StmtAction>>,
    pub table_sections: BTreeMap<Vec<String>, usize>,
    pub dotted_homes: BTreeMap<Vec<String>, DottedHome>,
    pub dest_prefixes: BTreeSet<Vec<String>>,
    pub is_global: bool,
}

impl Plan {
    fn build(doc: &Doc<'_>, is_global: bool) -> Self {
        let (_, dest_prefixes) = destination_tables_and_prefixes(doc, is_global);
        let mut plan = Self {
            header_actions: vec![HeaderAction::Keep; doc.sections.len()],
            stmt_actions: doc
                .sections
                .iter()
                .map(|s| vec![StmtAction::Keep; s.stmts.len()])
                .collect(),
            table_sections: BTreeMap::new(),
            dotted_homes: BTreeMap::new(),
            dest_prefixes,
            is_global,
        };
        plan.register_existing_headers(doc);
        plan.mark_opened_inlines_and_dotted_homes(doc);
        plan.plan_section_headers(doc);
        plan.plan_remaining_old_stmts(doc);
        plan
    }

    fn register_existing_headers(&mut self, doc: &Doc<'_>) {
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            let Some(header) = &sec.header else {
                continue;
            };
            if header.is_array {
                continue;
            }
            if path_eq(&header.path, &["testing"]) {
                let dst = vec!["test".to_owned()];
                self.header_actions[sec_idx] = HeaderAction::RenameInPlace(dst.clone());
                self.table_sections.insert(dst, sec_idx);
                continue;
            }
            if is_empty_old_table(&header.path, self.is_global) {
                continue;
            }
            if !section_all_old_or_opened(sec, self.is_global, &self.dest_prefixes) {
                self.table_sections.insert(header.path.clone(), sec_idx);
            }
        }
    }

    fn mark_opened_inlines_and_dotted_homes(&mut self, doc: &Doc<'_>) {
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            let sec_path = sec.header.as_ref().map_or(&[][..], |h| h.path.as_slice());
            for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
                if must_open_inline(stmt, self.is_global, &self.dest_prefixes) {
                    self.stmt_actions[sec_idx][stmt_idx] = StmtAction::OpenInline;
                    continue;
                }
                if path_eq(&stmt.full_path, &["testing"]) && stmt.inline_table.is_some() {
                    self.stmt_actions[sec_idx][stmt_idx] =
                        StmtAction::RenameKeyInPlace("test".to_owned());
                    continue;
                }
                if rename_of(&stmt.full_path, self.is_global).is_some() {
                    continue;
                }
                if stmt.rel_path.len() >= 2 {
                    for len in 1..stmt.rel_path.len() {
                        let mut abs_tbl = sec_path.to_vec();
                        abs_tbl.extend(stmt.rel_path[..len].iter().cloned());
                        self.dotted_homes.insert(
                            abs_tbl,
                            DottedHome {
                                last_line: stmt.last_line,
                                rel_prefix: stmt.rel_path[..len].to_vec(),
                            },
                        );
                    }
                }
            }
        }
    }

    fn plan_section_headers(&mut self, doc: &Doc<'_>) {
        // First pass: non-empty old sections claim destination tables.
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            let Some(header) = &sec.header else {
                continue;
            };
            if header.is_array || path_eq(&header.path, &["testing"]) || sec.stmts.is_empty() {
                continue;
            }
            if !section_all_old_or_opened(sec, self.is_global, &self.dest_prefixes) {
                continue;
            }
            let direct_only = sec.stmts.iter().enumerate().all(|(i, s)| {
                !matches!(self.stmt_actions[sec_idx][i], StmtAction::OpenInline)
                    && s.rel_path.len() == 1
                    && rename_of(&s.full_path, self.is_global).is_some()
            });
            if direct_only {
                self.plan_direct_old_section(sec_idx, sec);
            } else if let Some(first_dst) = first_section_destination(sec, self.is_global) {
                self.header_actions[sec_idx] = HeaderAction::RemoveMoveComments(first_dst);
            } else if is_empty_old_table(&header.path, self.is_global) {
                self.header_actions[sec_idx] = HeaderAction::RemoveKeepComments;
            }
        }
        // Second pass: empty old sections move comments to existing destinations, rename in place
        // when comments would otherwise fall under a preceding table, or strip at root.
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            let Some(header) = &sec.header else {
                continue;
            };
            if header.is_array || path_eq(&header.path, &["testing"]) || !sec.stmts.is_empty() {
                continue;
            }
            if !is_empty_old_table(&header.path, self.is_global) {
                continue;
            }
            self.plan_empty_old_section(doc, sec_idx, sec, &header.path);
        }
    }

    fn plan_empty_old_section(
        &mut self,
        doc: &Doc<'_>,
        sec_idx: usize,
        sec: &Section,
        path: &[String],
    ) {
        let Some(header) = &sec.header else {
            return;
        };
        let mut dest = empty_old_table_replacement(path, self.is_global);
        if path_eq(path, &["defaults"]) {
            let test = vec!["test".to_owned()];
            let general = vec!["general".to_owned()];
            if self.table_sections.contains_key(&test) || self.dotted_homes.contains_key(&test) {
                dest = Some(test);
            } else if self.table_sections.contains_key(&general)
                || self.dotted_homes.contains_key(&general)
            {
                dest = Some(general);
            }
        }
        let body_end = section_body_end(doc, sec);
        let has_body_comments =
            ((header.line_idx + 1)..body_end).any(|idx| doc.lines[idx].is_comment_only());
        let has_comments = header.inline_comment.is_some() || has_body_comments;
        if let Some(dst) = dest {
            if self.table_sections.contains_key(&dst) || self.dotted_homes.contains_key(&dst) {
                self.header_actions[sec_idx] = HeaderAction::RemoveMoveComments(dst);
                return;
            }
            let preceded_by_kept_table = (1..sec_idx).any(|prev| {
                doc.sections[prev].header.is_some()
                    && matches!(
                        self.header_actions[prev],
                        HeaderAction::Keep | HeaderAction::RenameInPlace(_)
                    )
            });
            if has_comments && preceded_by_kept_table {
                self.header_actions[sec_idx] = HeaderAction::RenameInPlace(dst.clone());
                self.table_sections.insert(dst, sec_idx);
                return;
            }
        }
        self.header_actions[sec_idx] = HeaderAction::RemoveKeepComments;
    }

    fn plan_direct_old_section(&mut self, sec_idx: usize, sec: &Section) {
        let mut primary: Option<Vec<String>> = None;
        for stmt in &sec.stmts {
            let Some(dst) = rename_of(&stmt.full_path, self.is_global) else {
                continue;
            };
            let dst_tbl = dst[..dst.len() - 1].to_vec();
            if !self.table_sections.contains_key(&dst_tbl)
                && !self.dotted_homes.contains_key(&dst_tbl)
            {
                primary = Some(dst_tbl);
                break;
            }
        }
        if let Some(primary_dst) = primary {
            self.header_actions[sec_idx] = HeaderAction::RenameInPlace(primary_dst.clone());
            self.table_sections.insert(primary_dst.clone(), sec_idx);
            for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
                let Some(dst) = rename_of(&stmt.full_path, self.is_global) else {
                    continue;
                };
                let dst_tbl = dst[..dst.len() - 1].to_vec();
                let dst_leaf = dst.last().cloned().unwrap_or_default();
                if dst_tbl == primary_dst {
                    if stmt.rel_path.last() != Some(&dst_leaf) {
                        self.stmt_actions[sec_idx][stmt_idx] =
                            StmtAction::RenameKeyInPlace(format_segment(&dst_leaf));
                    }
                } else {
                    self.stmt_actions[sec_idx][stmt_idx] = StmtAction::MoveToTable {
                        dst_table: dst_tbl,
                        dst_leaf,
                    };
                }
            }
        } else if let Some(first_dst) = first_section_destination(sec, self.is_global) {
            self.header_actions[sec_idx] = HeaderAction::RemoveMoveComments(first_dst);
            for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
                if let Some(dst) = rename_of(&stmt.full_path, self.is_global) {
                    self.stmt_actions[sec_idx][stmt_idx] = StmtAction::MoveToTable {
                        dst_table: dst[..dst.len() - 1].to_vec(),
                        dst_leaf: dst.last().cloned().unwrap_or_default(),
                    };
                }
            }
        }
    }

    fn plan_remaining_old_stmts(&mut self, doc: &Doc<'_>) {
        let mut will_be_headers: BTreeSet<Vec<String>> =
            self.table_sections.keys().cloned().collect();
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
                if let StmtAction::MoveToTable { dst_table, .. } =
                    &self.stmt_actions[sec_idx][stmt_idx]
                {
                    will_be_headers.insert(dst_table.clone());
                } else if matches!(self.stmt_actions[sec_idx][stmt_idx], StmtAction::OpenInline)
                    && let Some(info) = &stmt.inline_table
                {
                    collect_inline_target_tables(
                        info,
                        self.is_global,
                        &self.dest_prefixes,
                        &mut will_be_headers,
                    );
                }
            }
        }
        let inline_paths = collect_kept_inline_paths(doc, &self.stmt_actions);
        for (sec_idx, sec) in doc.sections.iter().enumerate() {
            let sec_path = sec.header.as_ref().map_or(&[][..], |h| h.path.as_slice());
            if matches!(self.header_actions[sec_idx], HeaderAction::RenameInPlace(_)) {
                continue;
            }
            let header_kept = matches!(self.header_actions[sec_idx], HeaderAction::Keep);
            for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
                if !matches!(self.stmt_actions[sec_idx][stmt_idx], StmtAction::Keep) {
                    continue;
                }
                let Some(dst) = rename_of(&stmt.full_path, self.is_global) else {
                    continue;
                };
                if header_kept
                    && can_rename_dotted_in_place(sec_path, &dst, &will_be_headers, &inline_paths)
                    && stmt.rel_path.len() >= 2
                {
                    let rel = &dst[sec_path.len()..];
                    self.stmt_actions[sec_idx][stmt_idx] =
                        StmtAction::RenameKeyInPlace(format_path(rel));
                } else {
                    let dst_table = dst[..dst.len() - 1].to_vec();
                    will_be_headers.insert(dst_table.clone());
                    self.stmt_actions[sec_idx][stmt_idx] = StmtAction::MoveToTable {
                        dst_table,
                        dst_leaf: dst.last().cloned().unwrap_or_default(),
                    };
                }
            }
        }
    }
}

fn section_all_old_or_opened(
    sec: &Section,
    is_global: bool,
    dest_prefixes: &BTreeSet<Vec<String>>,
) -> bool {
    !sec.stmts.is_empty()
        && sec.stmts.iter().all(|stmt| {
            rename_of(&stmt.full_path, is_global).is_some()
                || must_open_inline(stmt, is_global, dest_prefixes)
        })
}

fn first_section_destination(sec: &Section, is_global: bool) -> Option<Vec<String>> {
    for stmt in &sec.stmts {
        if let Some(dst) = rename_of(&stmt.full_path, is_global)
            && dst.len() >= 2
        {
            return Some(dst[..dst.len() - 1].to_vec());
        }
        if let Some(info) = &stmt.inline_table
            && let Some(dst) = first_inline_destination(&info.entries, is_global)
        {
            return Some(dst);
        }
    }
    None
}

fn first_inline_destination(entries: &[InlineEntry], is_global: bool) -> Option<Vec<String>> {
    for entry in entries {
        if let Some(dst) = rename_of(&entry.full_path, is_global)
            && dst.len() >= 2
        {
            return Some(dst[..dst.len() - 1].to_vec());
        }
        if let Some(nested) = &entry.nested
            && let Some(dst) = first_inline_destination(&nested.entries, is_global)
        {
            return Some(dst);
        }
    }
    None
}

fn collect_inline_target_tables(
    info: &InlineTableInfo,
    is_global: bool,
    dest_prefixes: &BTreeSet<Vec<String>>,
    out: &mut BTreeSet<Vec<String>>,
) {
    for entry in &info.entries {
        if let Some(dst) = rename_of(&entry.full_path, is_global) {
            if dst.len() >= 2 {
                out.insert(dst[..dst.len() - 1].to_vec());
            }
        } else if let Some(nested) = &entry.nested {
            if inline_contains_old(nested, is_global) || dest_prefixes.contains(&entry.full_path) {
                collect_inline_target_tables(nested, is_global, dest_prefixes, out);
            } else if entry.full_path.len() >= 2 {
                out.insert(entry.full_path[..entry.full_path.len() - 1].to_vec());
            }
        } else if entry.full_path.len() >= 2 {
            out.insert(entry.full_path[..entry.full_path.len() - 1].to_vec());
        }
    }
}

fn collect_kept_inline_paths(doc: &Doc<'_>, actions: &[Vec<StmtAction>]) -> BTreeSet<Vec<String>> {
    let mut out = BTreeSet::new();
    for (sec_idx, sec) in doc.sections.iter().enumerate() {
        for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
            if stmt.inline_table.is_some()
                && !matches!(actions[sec_idx][stmt_idx], StmtAction::OpenInline)
            {
                out.insert(stmt.full_path.clone());
            }
        }
    }
    out
}

fn can_rename_dotted_in_place(
    sec_path: &[String],
    dst: &[String],
    will_be_headers: &BTreeSet<Vec<String>>,
    inline_paths: &BTreeSet<Vec<String>>,
) -> bool {
    if !dst.starts_with(sec_path) {
        return false;
    }
    let rel = &dst[sec_path.len()..];
    if rel.len() < 2 {
        return false;
    }
    for len in 1..rel.len() {
        let mut prefix = sec_path.to_vec();
        prefix.extend(rel[..len].iter().cloned());
        if will_be_headers.contains(&prefix) || inline_paths.contains(&prefix) {
            return false;
        }
    }
    true
}
