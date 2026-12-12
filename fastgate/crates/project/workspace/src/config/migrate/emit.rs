//! Byte-range line editor that applies a migration [`Plan`] to a scanned TOML [`Doc`].

use super::rewrite::{HeaderAction, Plan, StmtAction};
use super::rules::{
    format_path, format_segment, inline_contains_old, is_empty_old_table, rename_of,
};
use super::scan::{Doc, InlineTableInfo, Section, Stmt, section_body_end};
use std::collections::{BTreeMap, BTreeSet};

/// Applies `plan` to `doc` using `eol` for newly synthesized lines.
pub(super) fn apply(doc: &Doc<'_>, plan: &Plan, eol: &str) -> String {
    let mut ed = Editor::new(doc, plan, eol);
    for (sec_idx, sec) in doc.sections.iter().enumerate() {
        ed.apply_section_header(doc, sec_idx, sec, plan);
        ed.apply_section_stmts(doc, sec_idx, sec, plan);
    }
    ed.finish(doc)
}

struct LineSlot {
    content: Option<String>,
    after_same_table: Vec<String>,
    after_new_secs: Vec<usize>,
}

struct NewSec {
    table: Vec<String>,
    header_comments: Vec<String>,
    body_lines: Vec<String>,
}

struct Editor<'a> {
    slots: Vec<LineSlot>,
    new_secs: Vec<NewSec>,
    new_sec_by_table: BTreeMap<Vec<String>, usize>,
    section_insert_line: Vec<usize>,
    eol: &'a str,
}

impl<'a> Editor<'a> {
    fn new(doc: &Doc<'_>, plan: &Plan, eol: &'a str) -> Self {
        let slots = doc
            .lines
            .iter()
            .map(|l| LineSlot {
                content: Some(doc.src[l.start..l.end_with_lf].to_owned()),
                after_same_table: Vec::new(),
                after_new_secs: Vec::new(),
            })
            .collect();
        let section_insert_line = doc
            .sections
            .iter()
            .enumerate()
            .map(|(sec_idx, sec)| compute_insert_line(sec, &plan.stmt_actions[sec_idx]))
            .collect();
        Self {
            slots,
            new_secs: Vec::new(),
            new_sec_by_table: BTreeMap::new(),
            section_insert_line,
            eol,
        }
    }

    fn apply_section_header(&mut self, doc: &Doc<'_>, sec_idx: usize, sec: &Section, plan: &Plan) {
        let Some(header) = &sec.header else {
            return;
        };
        match &plan.header_actions[sec_idx] {
            HeaderAction::Keep => {}
            HeaderAction::RenameInPlace(new_path) => {
                let line = &doc.lines[header.line_idx];
                let rel_start = header.bracket_span.start - line.start;
                let rel_end = header.bracket_span.end - line.start;
                let replacement = format!("[{}]", format_path(new_path));
                if let Some(buf) = &mut self.slots[header.line_idx].content {
                    buf.replace_range(rel_start..rel_end, &replacement);
                }
            }
            HeaderAction::RemoveKeepComments => {
                let line = &doc.lines[header.line_idx];
                if let Some(c_span) = &header.inline_comment {
                    let rel = c_span.start - line.start;
                    if let Some(buf) = &mut self.slots[header.line_idx].content {
                        buf.replace_range(..rel, "");
                    }
                } else {
                    self.slots[header.line_idx].content = None;
                }
            }
            HeaderAction::RemoveMoveComments(dst_tbl) => {
                let mut comments = self.take_leading_comments(doc, header.line_idx, 0);
                if let Some(c_span) = &header.inline_comment {
                    comments.push(format!("{}{}", &doc.src[c_span.clone()], self.eol));
                }
                self.slots[header.line_idx].content = None;
                if !comments.is_empty() {
                    let anchor = self.section_anchor(doc, sec_idx, sec, plan);
                    self.push_header_comments(dst_tbl, comments, anchor, plan);
                }
            }
        }
    }

    fn apply_section_stmts(&mut self, doc: &Doc<'_>, sec_idx: usize, sec: &Section, plan: &Plan) {
        let floor = sec.header.as_ref().map_or(0, |h| h.line_idx + 1);
        let section_removed_dst = match &plan.header_actions[sec_idx] {
            HeaderAction::RemoveMoveComments(dst) => Some(dst.clone()),
            _ => None,
        };
        let mut last_moved_dst = section_removed_dst.clone();
        for (stmt_idx, stmt) in sec.stmts.iter().enumerate() {
            let prev_end = if stmt_idx == 0 {
                floor
            } else {
                sec.stmts[stmt_idx - 1].last_line + 1
            };
            match &plan.stmt_actions[sec_idx][stmt_idx] {
                StmtAction::Keep => {}
                StmtAction::RenameKeyInPlace(new_key) => {
                    let line = &doc.lines[stmt.first_line];
                    let rel_start = stmt.key_span.start - line.start;
                    let rel_end = stmt.key_span.end - line.start;
                    if let Some(buf) = &mut self.slots[stmt.first_line].content {
                        buf.replace_range(rel_start..rel_end, new_key);
                    }
                }
                StmtAction::MoveToTable {
                    dst_table,
                    dst_leaf,
                } => {
                    let mut lines = if section_removed_dst.is_some() {
                        self.take_all_comments_in_range(doc, prev_end, stmt.first_line)
                    } else {
                        self.take_leading_comments(doc, stmt.first_line, prev_end)
                    };
                    let moved_key = self.target_key_text(dst_table, dst_leaf, plan);
                    lines.extend(self.take_stmt_lines(doc, stmt, &moved_key));
                    let anchor = self.section_anchor(doc, sec_idx, sec, plan);
                    self.push_body_lines(dst_table, lines, anchor, plan);
                    last_moved_dst = Some(dst_table.clone());
                }
                StmtAction::OpenInline => {
                    self.apply_open_inline(doc, sec_idx, sec, stmt, prev_end, plan);
                }
            }
        }
        if let Some(tail_dst) = last_moved_dst
            && section_removed_dst.is_some()
        {
            let tail_start = sec.stmts.last().map_or(floor, |s| s.last_line + 1);
            let body_end = section_body_end(doc, sec);
            let tail_comments = self.take_all_comments_in_range(doc, tail_start, body_end);
            if !tail_comments.is_empty() {
                let anchor = self.section_anchor(doc, sec_idx, sec, plan);
                self.push_body_lines(&tail_dst, tail_comments, anchor, plan);
            }
        }
    }

    fn apply_open_inline(
        &mut self,
        doc: &Doc<'_>,
        sec_idx: usize,
        sec: &Section,
        stmt: &Stmt,
        prev_end: usize,
        plan: &Plan,
    ) {
        let Some(info) = &stmt.inline_table else {
            return;
        };
        let mut comments = self.take_leading_comments(doc, stmt.first_line, prev_end);
        let mut entries_out: Vec<(Vec<String>, String, String)> = Vec::new();
        collect_opened_inline_entries(
            doc.src,
            info,
            plan.is_global,
            &plan.dest_prefixes,
            self.eol,
            &mut comments,
            &mut entries_out,
        );
        if let Some(c_span) = &stmt.inline_comment {
            comments.push(format!("{}{}", &doc.src[c_span.clone()], self.eol));
        }
        for slot in &mut self.slots[stmt.first_line..=stmt.last_line] {
            slot.content = None;
        }
        if entries_out.is_empty() {
            if !comments.is_empty() {
                self.slots[stmt.first_line].content = Some(comments.concat());
            }
            return;
        }
        let anchor = self.inline_anchor(doc, sec_idx, sec, stmt, plan);
        let mut attached_comments = false;
        for (dst_tbl, dst_leaf, raw_val) in entries_out {
            if !attached_comments && !comments.is_empty() {
                self.push_header_comments(&dst_tbl, std::mem::take(&mut comments), anchor, plan);
                attached_comments = true;
            }
            let key_text = self.target_key_text(&dst_tbl, &dst_leaf, plan);
            let line = format!("{key_text} = {raw_val}{}", self.eol);
            self.push_body_lines(&dst_tbl, vec![line], anchor, plan);
        }
    }

    fn target_key_text(&self, dst_tbl: &[String], dst_leaf: &str, plan: &Plan) -> String {
        if !plan.table_sections.contains_key(dst_tbl)
            && let Some(home) = plan.dotted_homes.get(dst_tbl)
        {
            let mut full = home.rel_prefix.clone();
            full.push(dst_leaf.to_owned());
            return format_path(&full);
        }
        format_segment(dst_leaf)
    }

    fn section_anchor(&self, doc: &Doc<'_>, sec_idx: usize, sec: &Section, plan: &Plan) -> usize {
        if sec.stmts.iter().enumerate().any(|(i, _)| {
            matches!(
                plan.stmt_actions[sec_idx][i],
                StmtAction::Keep | StmtAction::RenameKeyInPlace(_)
            )
        }) {
            let insert = self.section_insert_line[sec_idx];
            // Place newly created sections after any trailing comments belonging to `sec`, so
            // comments of a kept table never end up inside the newly emitted table below it.
            let body_end = section_body_end(doc, sec);
            let last_comment = (insert..body_end)
                .rev()
                .find(|&idx| self.slots[idx].content.is_some() && doc.lines[idx].is_comment_only());
            return last_comment.unwrap_or(insert);
        }
        sec.stmts.last().map_or(sec.line_start, |s| s.last_line)
    }

    fn inline_anchor(
        &self,
        doc: &Doc<'_>,
        sec_idx: usize,
        sec: &Section,
        stmt: &Stmt,
        plan: &Plan,
    ) -> usize {
        let has_staying = sec.stmts.iter().enumerate().any(|(i, _)| {
            matches!(
                plan.stmt_actions[sec_idx][i],
                StmtAction::Keep | StmtAction::RenameKeyInPlace(_)
            )
        });
        if has_staying {
            self.section_anchor(doc, sec_idx, sec, plan)
        } else {
            stmt.last_line
        }
    }

    fn take_all_comments_in_range(
        &mut self,
        doc: &Doc<'_>,
        start: usize,
        end: usize,
    ) -> Vec<String> {
        let mut taken = Vec::new();
        for idx in start..end {
            if self.slots[idx].content.is_some()
                && doc.lines[idx].is_comment_only()
                && let Some(mut line) = self.slots[idx].content.take()
            {
                if !line.ends_with('\n') {
                    line.push_str(self.eol);
                }
                taken.push(line);
            }
        }
        taken
    }

    fn take_leading_comments(
        &mut self,
        doc: &Doc<'_>,
        target_line: usize,
        floor: usize,
    ) -> Vec<String> {
        let mut start = target_line;
        while start > floor {
            let prev = start - 1;
            if self.slots[prev].content.is_some() && doc.lines[prev].is_comment_only() {
                start = prev;
            } else {
                break;
            }
        }
        let mut taken = Vec::new();
        for idx in start..target_line {
            if let Some(mut line) = self.slots[idx].content.take() {
                if !line.ends_with('\n') {
                    line.push_str(self.eol);
                }
                taken.push(line);
            }
        }
        taken
    }

    fn take_stmt_lines(&mut self, doc: &Doc<'_>, stmt: &Stmt, new_key: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for idx in stmt.first_line..=stmt.last_line {
            let Some(mut line) = self.slots[idx].content.take() else {
                continue;
            };
            if idx == stmt.first_line {
                let rel_start = stmt.key_span.start - doc.lines[idx].start;
                let rel_end = stmt.key_span.end - doc.lines[idx].start;
                line.replace_range(rel_start..rel_end, new_key);
            }
            if !line.ends_with('\n') {
                line.push_str(self.eol);
            }
            lines.push(line);
        }
        lines
    }

    fn push_header_comments(
        &mut self,
        dst_tbl: &[String],
        comments: Vec<String>,
        anchor: usize,
        plan: &Plan,
    ) {
        if let Some(&target_sec) = plan.table_sections.get(dst_tbl) {
            let line = self.section_insert_line[target_sec];
            self.slots[line].after_same_table.extend(comments);
            return;
        }
        if let Some(home) = plan.dotted_homes.get(dst_tbl) {
            self.slots[home.last_line].after_same_table.extend(comments);
            return;
        }
        let sec_id = self.ensure_new_sec(dst_tbl, anchor);
        self.new_secs[sec_id].header_comments.extend(comments);
    }

    fn push_body_lines(
        &mut self,
        dst_tbl: &[String],
        lines: Vec<String>,
        anchor: usize,
        plan: &Plan,
    ) {
        if let Some(&target_sec) = plan.table_sections.get(dst_tbl) {
            let line = self.section_insert_line[target_sec];
            self.slots[line].after_same_table.extend(lines);
            return;
        }
        if let Some(home) = plan.dotted_homes.get(dst_tbl) {
            self.slots[home.last_line].after_same_table.extend(lines);
            return;
        }
        let sec_id = self.ensure_new_sec(dst_tbl, anchor);
        self.new_secs[sec_id].body_lines.extend(lines);
    }

    fn ensure_new_sec(&mut self, dst_tbl: &[String], anchor: usize) -> usize {
        if let Some(&id) = self.new_sec_by_table.get(dst_tbl) {
            return id;
        }
        let id = self.new_secs.len();
        self.new_secs.push(NewSec {
            table: dst_tbl.to_vec(),
            header_comments: Vec::new(),
            body_lines: Vec::new(),
        });
        self.new_sec_by_table.insert(dst_tbl.to_vec(), id);
        self.slots[anchor].after_new_secs.push(id);
        id
    }

    fn finish(self, doc: &Doc<'_>) -> String {
        let had_trailing_nl = doc.src.ends_with('\n');
        let mut out = String::with_capacity(doc.src.len() + 64);
        let mut last_was_inserted = false;
        let mut prev_was_comment = false;
        let mut saw_removed_since_content = false;
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(line) = &slot.content {
                let starts_header_or_comment = doc.lines[idx].is_comment_only()
                    || line.trim_start_matches([' ', '\t']).starts_with('[');
                if saw_removed_since_content && prev_was_comment && starts_header_or_comment {
                    ensure_blank_before_section(&mut out, self.eol);
                }
                out.push_str(line);
                last_was_inserted = false;
                prev_was_comment = doc.lines[idx].is_comment_only();
                saw_removed_since_content = false;
            } else {
                saw_removed_since_content = true;
            }
            if !slot.after_same_table.is_empty() {
                ensure_line_ended(&mut out, self.eol);
                let mut ends_with_comment = false;
                for line in &slot.after_same_table {
                    out.push_str(line);
                    ends_with_comment = line.trim_matches([' ', '\t', '\r', '\n']).starts_with('#');
                }
                last_was_inserted = true;
                prev_was_comment = ends_with_comment;
                saw_removed_since_content = ends_with_comment;
            }
            for &sec_id in &slot.after_new_secs {
                let sec = &self.new_secs[sec_id];
                if sec.header_comments.is_empty() && sec.body_lines.is_empty() {
                    continue;
                }
                ensure_blank_before_section(&mut out, self.eol);
                for c in &sec.header_comments {
                    out.push_str(c);
                }
                out.push('[');
                out.push_str(&format_path(&sec.table));
                out.push(']');
                out.push_str(self.eol);
                for line in &sec.body_lines {
                    out.push_str(line);
                }
                last_was_inserted = true;
                prev_was_comment = false;
                saw_removed_since_content = false;
            }
        }
        if !had_trailing_nl
            && last_was_inserted
            && let Some(stripped) = out.strip_suffix(self.eol)
        {
            out.truncate(stripped.len());
        }
        out
    }
}

fn compute_insert_line(sec: &Section, actions: &[StmtAction]) -> usize {
    for (idx, stmt) in sec.stmts.iter().enumerate().rev() {
        if matches!(
            actions[idx],
            StmtAction::Keep | StmtAction::RenameKeyInPlace(_)
        ) {
            return stmt.last_line;
        }
    }
    sec.header.as_ref().map_or(sec.line_start, |h| h.line_idx)
}

fn collect_opened_inline_entries(
    src: &str,
    info: &InlineTableInfo,
    is_global: bool,
    dest_prefixes: &BTreeSet<Vec<String>>,
    eol: &str,
    comments: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, String, String)>,
) {
    for c_span in &info.inner_comments {
        comments.push(format!("{}{eol}", &src[c_span.clone()]));
    }
    for entry in &info.entries {
        if let Some(dst) = rename_of(&entry.full_path, is_global)
            && dst.len() >= 2
        {
            out.push((
                dst[..dst.len() - 1].to_vec(),
                dst.last().cloned().unwrap_or_default(),
                src[entry.val_span.clone()].to_owned(),
            ));
            continue;
        }
        if let Some(nested) = &entry.nested {
            if nested.entries.is_empty() && is_empty_old_table(&entry.full_path, is_global) {
                for c_span in &nested.inner_comments {
                    comments.push(format!("{}{eol}", &src[c_span.clone()]));
                }
                continue;
            }
            if inline_contains_old(nested, is_global) || dest_prefixes.contains(&entry.full_path) {
                collect_opened_inline_entries(
                    src,
                    nested,
                    is_global,
                    dest_prefixes,
                    eol,
                    comments,
                    out,
                );
                continue;
            }
        }
        if entry.full_path.len() >= 2 {
            out.push((
                entry.full_path[..entry.full_path.len() - 1].to_vec(),
                entry.full_path.last().cloned().unwrap_or_default(),
                src[entry.val_span.clone()].to_owned(),
            ));
        }
    }
}

fn ensure_line_ended(out: &mut String, eol: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
}

fn ensure_blank_before_section(out: &mut String, eol: &str) {
    if out.is_empty() {
        return;
    }
    ensure_line_ended(out, eol);
    if !out.ends_with("\n\n") && !out.ends_with("\r\n\r\n") {
        out.push_str(eol);
    }
}
