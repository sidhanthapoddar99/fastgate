//! Parses custom-command rules and their `touch_nocreate` sibling outputs from CMake's
//! `build.make` files.

use super::super::shortened;
use super::Command;
use crate::changes::walk;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Walks `dir` for CMake's `build.make` files and parses custom commands and their `touch_nocreate`
/// sibling outputs.
pub(super) fn commands(dir: &Path) -> Vec<Command> {
    let mut commands = Vec::new();
    let _ = walk(dir, &mut |path, _| {
        if path.file_name().and_then(|name| name.to_str()) == Some("build.make")
            && let Ok(bytes) = fs::read(&path)
        {
            parse(&String::from_utf8_lossy(&bytes), &mut commands);
        }
    });
    commands
}

#[derive(Default)]
struct Rule {
    inputs: Vec<String>,
    recipe: Vec<String>,
}

fn parse(text: &str, commands: &mut Vec<Command>) {
    let (rules, phony) = collect_rules(text);
    merge_rules(rules, &phony, commands);
}

fn collect_rules(text: &str) -> (BTreeMap<String, Rule>, BTreeSet<String>) {
    let mut rules: BTreeMap<String, Rule> = BTreeMap::new();
    let mut phony = BTreeSet::new();
    let mut current: Vec<String> = Vec::new();
    for line in logical_lines(text) {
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
        current = record_header(trimmed, &mut rules, &mut phony);
    }
    (rules, phony)
}

fn record_header(
    line: &str,
    rules: &mut BTreeMap<String, Rule>,
    phony: &mut BTreeSet<String>,
) -> Vec<String> {
    let Some((lhs, rhs)) = split_rule(line) else {
        return Vec::new();
    };
    let targets = tokens(lhs, false);
    let prereqs = tokens(rhs, true);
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

fn merge_rules(
    rules: BTreeMap<String, Rule>,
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

fn logical_lines(text: &str) -> Vec<String> {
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

fn split_rule(line: &str) -> Option<(&str, &str)> {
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

fn tokens(text: &str, stop_at_order_only: bool) -> Vec<String> {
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
