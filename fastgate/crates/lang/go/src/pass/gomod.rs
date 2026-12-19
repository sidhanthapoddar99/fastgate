//! Reading local directory `replace` manifests from a main module's `go.mod`.
//!
//! Per Go's module specification, in non-workspace mode only the main module's `go.mod` applies
//! `replace` directives, and a versioned replacement always carries a `v`-prefixed version token
//! on the right-hand side of `=>`. A local directory replacement names a folder whose `go.mod`
//! (and `go.sum`, when present) Go reads during module graph construction even when no package
//! from that module is imported.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

const MAX_MOD_BYTES: usize = 4 << 20;

/// The `go.sum` beside `go_mod`, when it exists as a regular file.
pub(super) fn sum_beside(go_mod: &Path) -> Option<PathBuf> {
    let sum = go_mod.parent()?.join("go.sum");
    sum.is_file().then_some(sum)
}

/// Every local directory replacement's `go.mod` (and `go.sum`, when present) declared in `gomod`.
/// Returns `Err(())` only when `gomod` cannot be read or parsed cleanly.
pub(super) fn local_replace_manifests(gomod: &Path) -> Result<Vec<PathBuf>, ()> {
    if fastgate_base::forbidden(gomod) {
        return Err(());
    }
    let gomod_dir = gomod.parent().ok_or(())?;
    let bytes = fastgate_base::fs::regular::read(gomod, MAX_MOD_BYTES)
        .ok()
        .flatten()
        .ok_or(())?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ())?;
    let mut manifests = BTreeSet::new();
    let mut in_block = false;
    for raw_line in text.lines() {
        let tokens = tokenize_mod_line(raw_line);
        if tokens.is_empty() {
            continue;
        }
        in_block = handle_mod_line(gomod_dir, &tokens, in_block, &mut manifests)?;
    }
    if in_block {
        return Err(());
    }
    Ok(manifests.into_iter().collect())
}

fn handle_mod_line(
    gomod_dir: &Path,
    tokens: &[String],
    in_block: bool,
    manifests: &mut BTreeSet<PathBuf>,
) -> Result<bool, ()> {
    if in_block {
        if tokens[0] == ")" {
            return Ok(false);
        }
        record_replace_spec(gomod_dir, tokens, manifests)?;
        return Ok(true);
    }
    if tokens[0] != "replace" {
        return Ok(false);
    }
    let rest = &tokens[1..];
    if rest.first().is_some_and(|tok| tok == "(") {
        let inner = &rest[1..];
        if let Some(close) = inner.iter().position(|tok| tok == ")") {
            if !inner[..close].is_empty() {
                record_replace_spec(gomod_dir, &inner[..close], manifests)?;
            }
            return Ok(false);
        }
        if !inner.is_empty() {
            record_replace_spec(gomod_dir, inner, manifests)?;
        }
        return Ok(true);
    }
    record_replace_spec(gomod_dir, rest, manifests)?;
    Ok(false)
}

fn record_replace_spec(
    gomod_dir: &Path,
    tokens: &[String],
    manifests: &mut BTreeSet<PathBuf>,
) -> Result<(), ()> {
    let arrow = tokens.iter().position(|tok| tok == "=>").ok_or(())?;
    let rhs = &tokens[arrow + 1..];
    if rhs.len() == 2 && rhs[1].starts_with('v') {
        return Ok(());
    }
    if rhs.len() != 1 || rhs[0].is_empty() {
        return Err(());
    }
    let target = Path::new(&rhs[0]);
    let dir = if target.is_absolute() {
        lexical_clean(target)
    } else {
        lexical_clean(&gomod_dir.join(target))
    };
    let manifest = dir.join("go.mod");
    if let Some(sum) = sum_beside(&manifest) {
        manifests.insert(sum);
    }
    manifests.insert(manifest);
    Ok(())
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(component.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn flush_token(tokens: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        tokens.push(std::mem::take(current));
    }
}

fn read_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, quote: char) -> String {
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if quote == '"' && c == '\\' {
            if let Some(esc) = chars.next() {
                out.push(esc);
            }
        } else if c == quote {
            break;
        } else {
            out.push(c);
        }
    }
    out
}

fn tokenize_mod_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '/' if chars.peek() == Some(&'/') => break,
            '"' | '`' => {
                flush_token(&mut tokens, &mut current);
                tokens.push(read_quoted(&mut chars, ch));
            }
            '(' | ')' => {
                flush_token(&mut tokens, &mut current);
                tokens.push(ch.to_string());
            }
            c if c.is_whitespace() => flush_token(&mut tokens, &mut current),
            c => current.push(c),
        }
    }
    flush_token(&mut tokens, &mut current);
    tokens
}
