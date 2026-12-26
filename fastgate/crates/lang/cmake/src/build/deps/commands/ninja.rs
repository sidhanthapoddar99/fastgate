//! Parses `CUSTOM_COMMAND` build edges from CMake's `build.ninja` and its `subninja`/`include`
//! files without spawning `ninja` or walking the build folder.

use super::Command;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Reads `build.ninja` and any `subninja`/`include` files it names.
pub(super) fn commands(dir: &Path) -> Vec<Command> {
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
        parse(&text, dir, &mut workdir, &mut commands, &mut queue);
    }
    commands
}

fn parse(
    text: &str,
    dir: &Path,
    workdir: &mut String,
    commands: &mut Vec<Command>,
    queue: &mut Vec<PathBuf>,
) {
    for line in logical_lines(text) {
        if let Some(rest) = line.strip_prefix("cmake_ninja_workdir")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            *workdir = unescape(val.trim());
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("subninja ")
            .or_else(|| line.strip_prefix("include "))
        {
            let path = unescape(rest.trim());
            if !path.is_empty() && !path.ends_with("rules.ninja") {
                queue.push(dir.join(path));
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("build ") else {
            continue;
        };
        if let Some(command) = parse_build(rest, workdir) {
            commands.push(command);
        }
    }
}

/// Joins Ninja `$\n` line continuations (an odd number of trailing `$` continues onto the next
/// line, stripping leading whitespace on the continuation line).
fn logical_lines(text: &str) -> Vec<String> {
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

fn parse_build(rest: &str, workdir: &str) -> Option<Command> {
    let (lhs, rhs) = split_unescaped_colon(rest)?;
    let mut rhs_tokens = tokens(rhs).into_iter();
    let rule = rhs_tokens.next()?;
    if rule != "CUSTOM_COMMAND" && !rule.starts_with("CUSTOM_COMMAND_") {
        return None;
    }
    let expand = |token: &str| {
        let replaced = token
            .replace("${cmake_ninja_workdir}", workdir)
            .replace("$cmake_ninja_workdir", workdir);
        unescape(&replaced)
    };
    let outputs: Vec<String> = tokens(lhs)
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
fn tokens(text: &str) -> Vec<String> {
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

fn unescape(token: &str) -> String {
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
