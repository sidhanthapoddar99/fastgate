//! Custom-command inputs and uncompiled outputs parsed from CMake's Ninja or Make rules.
//!
//! A build command that produces at least one compiled file (named in `made`) counts its checkout
//! inputs through what it produces: those inputs join the build-read set, and every OTHER output
//! of that command that exists as a file in the build folder counts by content for every program.
//! Commands with no compiled output (such as a copy + stamp command) are left untouched so their
//! inputs keep counting for all programs.

use super::shortened;
use crate::changes::walk;
use fastgate_base::path::canonical;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Checkout inputs and uncompiled build-folder outputs of source-generating build commands.
#[derive(Debug, Default)]
pub(crate) struct Generated {
    /// Project-relative slash paths of checkout inputs read by taken commands.
    pub built: BTreeSet<String>,
    /// Build-dir-relative slash paths of uncompiled outputs of taken commands that exist as files.
    pub outputs: Vec<String>,
}

struct Command {
    outputs: Vec<String>,
    inputs: Vec<String>,
}

/// Parses CMake's Ninja or Make rule files in `dir` once (without starting `ninja`) and returns
/// the checkout inputs and uncompiled existing outputs of commands with at least one output in
/// `made`.
pub(crate) fn generated(dir: &Path, made: &BTreeSet<String>, roots: &[&Path]) -> Generated {
    let made_norm: BTreeSet<String> = made
        .iter()
        .map(|path| shortened(path))
        .filter(|path| !path.is_empty())
        .collect();
    if made_norm.is_empty() {
        return Generated::default();
    }
    let real_dir = canonical(dir).unwrap_or_else(|_| dir.to_path_buf());
    let norm_roots: Vec<String> = roots
        .iter()
        .filter_map(|root| root.to_str().map(normalize_abs))
        .collect();
    let commands = if dir.join("build.ninja").is_file() {
        ninja_commands(dir)
    } else {
        make_commands(dir)
    };
    let mut built = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for command in commands {
        let mut rel_outputs = BTreeSet::new();
        for out in &command.outputs {
            if let Some(rel) = in_dir(out, dir, &real_dir) {
                rel_outputs.insert(rel);
            }
        }
        if !rel_outputs.iter().any(|rel| made_norm.contains(rel)) {
            continue;
        }
        for input in &command.inputs {
            if let Some(rel) = in_checkout(input, dir, &norm_roots) {
                built.insert(rel);
            }
        }
        for rel in rel_outputs {
            if !made_norm.contains(&rel) && dir.join(&rel).is_file() {
                outputs.insert(rel);
            }
        }
    }
    Generated {
        built,
        outputs: outputs.into_iter().collect(),
    }
}

/// Reads `build.ninja` and any `subninja`/`include` files it names, without walking `dir` or
/// spawning `ninja`.
fn ninja_commands(dir: &Path) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut visited = BTreeSet::new();
    let mut queue = vec![dir.join("build.ninja")];
    let mut workdir = String::new();
    while let Some(file) = queue.pop() {
        if !visited.insert(file.clone()) {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        parse_ninja(&text, dir, &mut workdir, &mut commands, &mut queue);
    }
    commands
}

fn parse_ninja(
    text: &str,
    dir: &Path,
    workdir: &mut String,
    commands: &mut Vec<Command>,
    queue: &mut Vec<PathBuf>,
) {
    for line in ninja_logical_lines(text) {
        if let Some(rest) = line.strip_prefix("cmake_ninja_workdir")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            *workdir = ninja_unescape(val.trim());
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("subninja ")
            .or_else(|| line.strip_prefix("include "))
        {
            let path = ninja_unescape(rest.trim());
            if !path.is_empty() && !path.ends_with("rules.ninja") {
                queue.push(dir.join(path));
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("build ") else {
            continue;
        };
        if let Some(command) = parse_ninja_build(rest, workdir) {
            commands.push(command);
        }
    }
}

/// Joins Ninja `$\n` line continuations (an odd number of trailing `$` continues onto the next
/// line, stripping leading whitespace on the continuation line).
fn ninja_logical_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut continuing = false;
    for raw in text.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let piece = if continuing {
            raw.trim_start_matches([' ', '\t'])
        } else {
            raw
        };
        let trailing_dollars = piece.bytes().rev().take_while(|&b| b == b'$').count();
        if trailing_dollars % 2 == 1 {
            current.push_str(&piece[..piece.len() - 1]);
            continuing = true;
        } else {
            current.push_str(piece);
            lines.push(std::mem::take(&mut current));
            continuing = false;
        }
    }
    if continuing {
        lines.push(current);
    }
    lines
}

fn parse_ninja_build(rest: &str, workdir: &str) -> Option<Command> {
    let (lhs, rhs) = split_unescaped_colon(rest)?;
    let mut rhs_tokens = ninja_tokens(rhs).into_iter();
    let rule = rhs_tokens.next()?;
    if rule != "CUSTOM_COMMAND" && !rule.starts_with("CUSTOM_COMMAND_") {
        return None;
    }
    let expand = |token: &str| {
        let replaced = token
            .replace("${cmake_ninja_workdir}", workdir)
            .replace("$cmake_ninja_workdir", workdir);
        ninja_unescape(&replaced)
    };
    let outputs: Vec<String> = ninja_tokens(lhs)
        .into_iter()
        .filter(|tok| tok != "|")
        .map(|tok| expand(&tok))
        .filter(|tok| !tok.is_empty())
        .collect();
    let mut inputs = Vec::new();
    for tok in rhs_tokens {
        if tok == "||" || tok == "|@" {
            break;
        }
        if tok == "|" {
            continue;
        }
        let expanded = expand(&tok);
        if !expanded.is_empty() {
            inputs.push(expanded);
        }
    }
    Some(Command { outputs, inputs })
}

fn split_unescaped_colon(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            i += 2;
            continue;
        }
        if bytes[i] == b':' {
            return Some((&text[..i], &text[i + 1..]));
        }
        i += 1;
    }
    None
}

/// Splits a Ninja build edge side into tokens, preserving `$ ` / `$:` / `$$` escapes and keeping
/// unescaped `||`, `|@`, and `|` as separate tokens.
fn ninja_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '$' => {
                cur.push('$');
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            ' ' | '\t' => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            '|' => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
                if matches!(chars.peek(), Some('|' | '@')) {
                    let second = chars.next().unwrap();
                    tokens.push(format!("|{second}"));
                } else {
                    tokens.push("|".to_owned());
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn ninja_unescape(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch == '$' {
            match chars.next() {
                Some(' ') => out.push(' '),
                Some(':') => out.push(':'),
                Some('$') => out.push('$'),
                Some(other) => {
                    out.push('$');
                    out.push(other);
                }
                None => out.push('$'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Walks `dir` for CMake's `build.make` files and parses custom commands and their `touch_nocreate`
/// sibling outputs.
fn make_commands(dir: &Path) -> Vec<Command> {
    let mut commands = Vec::new();
    let _ = walk(dir, &mut |path, _| {
        if path.file_name().and_then(|name| name.to_str()) == Some("build.make")
            && let Ok(bytes) = fs::read(&path)
        {
            parse_make(&String::from_utf8_lossy(&bytes), &mut commands);
        }
    });
    commands
}

#[derive(Default)]
struct MakeRule {
    inputs: Vec<String>,
    recipe: Vec<String>,
}

fn parse_make(text: &str, commands: &mut Vec<Command>) {
    let (rules, phony) = collect_make_rules(text);
    merge_make_rules(rules, &phony, commands);
}

fn collect_make_rules(text: &str) -> (BTreeMap<String, MakeRule>, BTreeSet<String>) {
    let mut rules: BTreeMap<String, MakeRule> = BTreeMap::new();
    let mut phony = BTreeSet::new();
    let mut current: Vec<String> = Vec::new();
    for line in make_logical_lines(text) {
        if let Some(recipe) = line.strip_prefix('\t') {
            let trimmed = recipe.trim();
            if !trimmed.is_empty() {
                for target in &current {
                    if let Some(rule) = rules.get_mut(target) {
                        rule.recipe.push(trimmed.to_owned());
                    }
                }
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            if trimmed.is_empty() {
                current.clear();
            }
            continue;
        }
        current = record_make_header(trimmed, &mut rules, &mut phony);
    }
    (rules, phony)
}

fn record_make_header(
    line: &str,
    rules: &mut BTreeMap<String, MakeRule>,
    phony: &mut BTreeSet<String>,
) -> Vec<String> {
    let Some((lhs, rhs)) = split_make_rule(line) else {
        return Vec::new();
    };
    let targets = make_tokens(lhs, false);
    let prereqs = make_tokens(rhs, true);
    if targets.len() == 1 && targets[0] == ".PHONY" {
        phony.extend(prereqs);
        return Vec::new();
    }
    if targets.is_empty() || targets.iter().any(|target| target.starts_with('.')) {
        return Vec::new();
    }
    for target in &targets {
        rules
            .entry(target.clone())
            .or_default()
            .inputs
            .extend(prereqs.iter().cloned());
    }
    targets
}

fn merge_make_rules(
    rules: BTreeMap<String, MakeRule>,
    phony: &BTreeSet<String>,
    commands: &mut Vec<Command>,
) {
    let mut siblings: Vec<(String, String)> = Vec::new();
    let mut primary: BTreeMap<String, Command> = BTreeMap::new();
    for (target, rule) in rules {
        if phony.contains(&target) || rule.recipe.is_empty() {
            continue;
        }
        if rule.recipe.len() == 1
            && rule.recipe[0].contains("touch_nocreate")
            && rule.inputs.len() == 1
        {
            siblings.push((target, rule.inputs[0].clone()));
            continue;
        }
        let key = shortened(&target);
        let entry = primary.entry(key).or_insert_with(|| Command {
            outputs: Vec::new(),
            inputs: Vec::new(),
        });
        entry.outputs.push(target);
        entry.inputs.extend(rule.inputs);
    }
    for (sibling, of) in siblings {
        if let Some(command) = primary.get_mut(&shortened(&of)) {
            command.outputs.push(sibling);
        }
    }
    commands.extend(primary.into_values());
}

fn make_logical_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut continuing = false;
    for raw in text.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let piece = if continuing { raw.trim_start() } else { raw };
        if let Some(head) = piece.strip_suffix('\\') {
            current.push_str(head);
            current.push(' ');
            continuing = true;
        } else {
            current.push_str(piece);
            lines.push(std::mem::take(&mut current));
            continuing = false;
        }
    }
    if continuing {
        lines.push(current);
    }
    lines
}

fn split_make_rule(line: &str) -> Option<(&str, &str)> {
    const DIRECTIVES: [&str; 13] = [
        "include ",
        "-include ",
        "sinclude ",
        "ifeq ",
        "ifneq ",
        "ifdef ",
        "ifndef ",
        "else",
        "endif",
        "export ",
        "unexport ",
        "define ",
        "override ",
    ];
    if DIRECTIVES.iter().any(|dir| line.starts_with(dir)) {
        return None;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'=' => return None,
            b':' => {
                if bytes.get(i + 1) == Some(&b'=')
                    || (bytes.get(i + 1) == Some(&b':') && bytes.get(i + 2) == Some(&b'='))
                {
                    return None;
                }
                return Some((&line[..i], &line[i + 1..]));
            }
            _ => i += 1,
        }
    }
    None
}

fn make_tokens(text: &str, stop_at_order_only: bool) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match (ch, chars.peek()) {
            ('\\', Some(' ' | '#' | ':' | '\\')) | ('$', Some('$')) => {
                cur.extend(chars.next());
            }
            (ch, _) if ch.is_whitespace() => {
                if !cur.is_empty() {
                    if stop_at_order_only && cur == "|" {
                        return tokens;
                    }
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() && !(stop_at_order_only && cur == "|") {
        tokens.push(cur);
    }
    tokens
}

/// Normalizes an absolute path (preserving leading `/`) by collapsing `.` and `..`.
fn normalize_abs(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    format!("/{}", parts.join("/"))
}

/// Normalizes `raw` to a slash path relative to `dir`, returning `None` if it lies outside `dir`.
fn in_dir(raw: &str, dir: &Path, real_dir: &Path) -> Option<String> {
    let rel = if Path::new(raw).is_absolute() {
        let abs = normalize_abs(raw);
        let stripped = [dir, real_dir].iter().find_map(|base| {
            let prefix = normalize_abs(base.to_str()?);
            let rest = abs.strip_prefix(&prefix)?;
            rest.strip_prefix('/')
        })?;
        stripped.to_owned()
    } else {
        shortened(raw)
    };
    if rel.is_empty() || rel == ".." || rel.starts_with("../") {
        None
    } else {
        Some(rel)
    }
}

/// Normalizes `raw` to a project-relative slash path if it lies under one of `roots`.
fn in_checkout(raw: &str, dir: &Path, roots: &[String]) -> Option<String> {
    let abs = if Path::new(raw).is_absolute() {
        normalize_abs(raw)
    } else {
        let joined = dir.join(raw);
        normalize_abs(joined.to_str()?)
    };
    for root in roots {
        if let Some(rest) = abs.strip_prefix(root)
            && let Some(rel) = rest.strip_prefix('/')
            && !rel.is_empty()
        {
            return Some(rel.to_owned());
        }
    }
    None
}
