//! TOML text into a [`Node`] tree, with the line and column of every key and value.

use crate::tree::source::LineIndex;
use crate::tree::{Entry, Node, Table, Value};
use fast_gate_diag::{Diagnostic, codes};
use std::path::Path;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// Parses one TOML document. `file` is the path every source in the tree names.
pub fn parse(text: &str, file: &Path) -> Result<Node, Diagnostic> {
    let index = LineIndex::new(text);
    let doc = DeTable::parse(text).map_err(|err| {
        let offset = err.span().map_or(0, |s| s.start);
        let message = err.message().trim().to_owned();
        let diag = Diagnostic::error(
            &codes::config::TOML_SYNTAX,
            format!("{} is not valid TOML: {message}", file.display()),
        );
        match index.source(file, offset).location("") {
            Some(loc) => diag.at(loc),
            None => diag,
        }
    })?;
    let start = doc.span().start;
    Ok(Node::new(
        Value::Table(table(doc.into_inner(), &index, file)),
        index.source(file, start),
    ))
}

fn table(t: DeTable<'_>, index: &LineIndex<'_>, file: &Path) -> Table {
    let entries = t
        .into_iter()
        .map(|(key, value)| {
            let key_source = index.source(file, key.span().start);
            let name = key.into_inner().into_owned();
            (
                name,
                Entry {
                    key_source,
                    node: node(value, index, file),
                },
            )
        })
        .collect();
    Table { entries }
}

fn node(v: Spanned<DeValue<'_>>, index: &LineIndex<'_>, file: &Path) -> Node {
    let source = index.source(file, v.span().start);
    let value = match v.into_inner() {
        DeValue::String(s) => Value::String(s.into_owned()),
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) => Value::Integer(n),
            // Out of range for i64: keep the text, so a type check reports it instead of a wrong number.
            Err(_) => Value::String(i.to_string()),
        },
        DeValue::Float(f) => Value::Float(f.as_str().parse().unwrap_or(f64::NAN)),
        DeValue::Boolean(b) => Value::Bool(b),
        DeValue::Datetime(d) => Value::Datetime(d.to_string()),
        DeValue::Array(items) => Value::Array(
            items
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, item)| Node {
                    local_index: Some(i),
                    ..node(item, index, file)
                })
                .collect(),
        ),
        DeValue::Table(t) => Value::Table(table(t, index, file)),
    };
    Node::new(value, source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::source::Source;

    fn at(line: u32, column: u32) -> Source {
        Source::File {
            file: "f.toml".into(),
            line,
            column,
        }
    }

    #[test]
    fn every_key_and_value_has_its_place() {
        let text = "[project]\nid = \"studio\"\n\n[[rule]]\npaths = [\"a/**\", \"b\"]\n";
        let root = parse(text, Path::new("f.toml")).expect("parses");
        let id = root.at(&["project", "id"]).expect("id");
        assert_eq!(id.value, Value::String("studio".into()));
        assert_eq!(id.source, at(2, 6));
        let key = &root
            .at(&["project"])
            .and_then(Node::table)
            .expect("table")
            .entries["id"];
        assert_eq!(key.key_source, at(2, 1));
        let b = root.at(&["rule", "0", "paths", "1"]).expect("b");
        assert_eq!(b.source, at(5, 18));
    }

    #[test]
    fn a_syntax_error_names_file_and_line() {
        let err = parse("a = 1\nb = = 2\n", Path::new("f.toml")).expect_err("bad toml");
        assert_eq!(err.code.id, "FG2003");
        let loc = err.location.expect("located");
        assert_eq!(loc.line, Some(2));
    }
}
