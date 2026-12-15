//! A small positive subset for reuse. Recognize bindings and literal values, never
//! evaluate code. A new loader, global, escape or statement stays out by default.

use crate::imports::{Sources, file_name, folder, join, js};
use std::collections::BTreeSet;

fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("__")
        && name != "pytest_plugins"
}

/// Quoted constants have no escapes or interpolation. Return the text after the closing quote.
fn literal(text: &str) -> Option<(&str, &str)> {
    let quote = text.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (body, rest) = text[1..].split_once(quote)?;
    (!body.contains('\\')).then_some((body, rest))
}

/// Only simple function headers, assignments and assertions on values from local
/// modules. No library call, attribute lookup, decorator or computed name is inferred.
pub(super) fn python(sources: &Sources<'_>, path: &str, text: &str) -> bool {
    text.is_ascii()
        && text.lines().all(|line| {
            let line = line.trim();
            if line.is_empty() {
                return true;
            }
            if let Some(module) = line.strip_prefix("import ") {
                return local(sources, path, module);
            }
            if let Some(from) = line.strip_prefix("from ") {
                return from.split_once(" import ").is_some_and(|(module, name)| {
                    identifier(name) && local(sources, path, module)
                });
            }
            python_body(line)
        })
}

fn python_body(line: &str) -> bool {
    let mut body = line;
    if let Some(header) = line.strip_prefix("def ") {
        let Some((name, rest)) = header.split_once('(') else {
            return false;
        };
        let Some((args, tail)) = rest.split_once("):") else {
            return false;
        };
        if !identifier(name) || !args.is_empty() && !args.split(',').all(|a| identifier(a.trim())) {
            return false;
        }
        body = tail.trim_start();
    }
    if matches!(body, "" | "pass") {
        return true;
    }
    if let Some(expr) = body
        .strip_prefix("assert ")
        .or_else(|| body.strip_prefix("return "))
    {
        return expression(expr, None);
    }
    body.split_once('=').is_some_and(|(name, expr)| {
        let name = name.trim();
        identifier(name) && expression(expr, None)
    })
}

fn local(sources: &Sources<'_>, path: &str, module: &str) -> bool {
    let (base, name) = match module.strip_prefix('.') {
        Some(name) => (folder(path), name),
        None => ("", module),
    };
    if !name.split('.').all(identifier) {
        return false;
    }
    let Some(place) = join(base, &name.replace('.', "/")) else {
        return false;
    };
    [".py", "/__init__.py"]
        .iter()
        .any(|suffix| sources.files.contains_key(&format!("{place}{suffix}")))
}

/// A web file may bind local values and use the ordinary test and expectation
/// functions. In particular the globals of the host are not available to this subset.
pub(super) fn web(text: &str) -> bool {
    let mut names = BTreeSet::new();
    text.is_ascii()
        && text.lines().all(|line| {
            let line = line.trim().trim_end_matches(';').trim_end();
            if line.is_empty() {
                return true;
            }
            let statement = line.strip_prefix("export ").unwrap_or(line);
            if let Some(value) = statement.strip_prefix("const ") {
                let Some((name, expr)) = value.split_once('=') else {
                    return false;
                };
                let name = name.trim();
                if !identifier(name) || !value_or_require(expr.trim(), &names) {
                    return false;
                }
                names.insert(name);
                return true;
            }
            if let Some(expr) = line.strip_prefix("module.exports =") {
                return value_or_require(expr.trim(), &names);
            }
            if let Some(spec) = line.strip_prefix("import ") {
                return imports(spec, &mut names);
            }
            if statement != line {
                // A re-export does not introduce a local binding.
                return statement == "{}" || imports(statement, &mut Names::new());
            }
            expression(line, Some(&names))
        })
}

type Names<'a> = BTreeSet<&'a str>;

fn imports<'a>(statement: &'a str, names: &mut Names<'a>) -> bool {
    let Some((bindings, spec)) = statement.split_once(" from ") else {
        return module_spec(statement);
    };
    let Some(list) = bindings.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    let Some((module, "")) = literal(spec) else {
        return false;
    };
    module_spec(spec)
        && list.split(',').map(str::trim).all(|name| {
            identifier(name)
                && (module.starts_with('.') || test_function(name))
                && names.insert(name)
        })
}

fn value_or_require(expr: &str, names: &Names<'_>) -> bool {
    if let Some(spec) = expr
        .strip_prefix("require(")
        .and_then(|s| s.strip_suffix(')'))
    {
        return module_spec(spec.trim());
    }
    expression(expr, Some(names))
}

fn module_spec(text: &str) -> bool {
    let Some((spec, "")) = literal(text) else {
        return false;
    };
    let local = spec.starts_with("./") || spec.starts_with("../");
    spec.len() < 300
        && (matches!(spec, "bun:test" | "vitest" | "@jest/globals")
            || local
                && !spec.contains(['?', '#', '%', ':'])
                && (!file_name(spec).contains('.') || js::is_code(spec)))
}

fn test_function(name: &str) -> bool {
    matches!(name, "test" | "it" | "expect" | "describe")
}

fn value(name: &str, rest: &str, web: Option<&Names<'_>>) -> bool {
    if !identifier(name) || rest.starts_with(['\'', '"']) {
        // An identifier against a quote may be the prefix of a Python f-string.
        return false;
    }
    let Some(names) = web else {
        return true;
    };
    test_function(name)
        || !rest.trim_start().starts_with('(')
            && (matches!(name, "true" | "false" | "null") || names.contains(name))
}

/// No computed properties, string interpolation, comments or implicit calls. Python
/// expressions have no calls at all. Web expressions have only the test vocabulary.
fn expression(mut text: &str, web: Option<&Names<'_>>) -> bool {
    while !text.is_empty() {
        let Some(first) = text.chars().next() else {
            return false;
        };
        match first {
            '\'' | '"' => {
                let Some((_, rest)) = literal(text) else {
                    return false;
                };
                text = rest;
            }
            ' ' | '\t' | '+' | '-' | '*' | '=' | '!' | '<' | '>' => text = &text[1..],
            '(' | ')' | ',' | '{' | '}' if web.is_some() => text = &text[1..],
            '.' if web.is_some() => {
                let Some(rest) = text
                    .strip_prefix(".toBe(")
                    .or_else(|| text.strip_prefix(".toEqual("))
                else {
                    return false;
                };
                text = rest;
            }
            c if c.is_ascii_digit() => text = text.trim_start_matches(|c: char| c.is_ascii_digit()),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let end = text.find(super::separator).unwrap_or(text.len());
                let (name, rest) = text.split_at(end);
                if !value(name, rest, web) {
                    return false;
                }
                text = rest;
            }
            _ => return false,
        }
    }
    true
}
