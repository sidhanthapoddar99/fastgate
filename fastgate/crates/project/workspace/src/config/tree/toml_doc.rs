//! TOML text into a [`Node`] tree, with the line and column of every key and value.

use crate::config::tree::source::LineIndex;
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Table, Value, join_index, join_key};
use fastgate_diag::{Diagnostic, codes};
use std::path::Path;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// Parses one TOML document, failing on any fault. `file` is the path every source names.
pub fn parse(text: &str, file: &Path) -> Result<Node, Vec<Diagnostic>> {
    match parse_partial(text, file)? {
        (node, faults) if faults.is_empty() => Ok(node),
        (_, faults) => Err(faults),
    }
}

/// Parses one TOML document. A syntax error stops the parse. A value the tree cannot hold, such
/// as an integer out of range, is reported at its key and left out, so the rest of the file is
/// still read and checked.
pub fn parse_partial(text: &str, file: &Path) -> Result<(Node, Vec<Diagnostic>), Vec<Diagnostic>> {
    let index = LineIndex::new(text);
    let doc = DeTable::parse(text).map_err(|err| {
        let offset = err.span().map_or(0, |s| s.start);
        let message = err.message().trim().to_owned();
        let diag = Diagnostic::error(
            &codes::config::TOML_SYNTAX,
            format!("{} is not valid TOML: {message}", file.display()),
        );
        vec![index.source(file, offset).place(diag, "")]
    })?;
    let start = doc.span().start;
    let mut reader = Reader {
        index: &index,
        file,
        faults: Vec::new(),
    };
    let root = reader.table(doc.into_inner(), "");
    let node = Node::new(Value::Table(root), index.source(file, start));
    Ok((node, reader.faults))
}

struct Reader<'a> {
    index: &'a LineIndex<'a>,
    file: &'a Path,
    faults: Vec<Diagnostic>,
}

impl Reader<'_> {
    fn table(&mut self, t: DeTable<'_>, at: &str) -> Table {
        let mut entries = std::collections::BTreeMap::new();
        for (key, value) in t {
            let key_source = self.index.source(self.file, key.span().start);
            let name = key.into_inner().into_owned();
            if let Some(node) = self.node(value, &join_key(at, &name)) {
                entries.insert(name, Entry { key_source, node });
            }
        }
        Table { entries }
    }

    fn node(&mut self, v: Spanned<DeValue<'_>>, at: &str) -> Option<Node> {
        let source = self.index.source(self.file, v.span().start);
        let value = match v.into_inner() {
            DeValue::String(s) => Value::String(s.into_owned()),
            DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
                Ok(n) => Value::Integer(n),
                Err(_) => {
                    self.out_of_range(&i.to_string(), &source, at);
                    return None;
                }
            },
            DeValue::Float(f) => Value::Float(f.as_str().parse().unwrap_or(f64::NAN)),
            DeValue::Boolean(b) => Value::Bool(b),
            DeValue::Datetime(d) => Value::Datetime(d.to_string()),
            DeValue::Array(items) => Value::Array(
                items
                    .iter()
                    .cloned()
                    .enumerate()
                    .filter_map(|(i, item)| {
                        let node = self.node(item, &join_index(at, i))?;
                        Some(Node {
                            local_index: Some(i),
                            ..node
                        })
                    })
                    .collect(),
            ),
            DeValue::Table(t) => Value::Table(self.table(t, at)),
        };
        Some(Node::new(value, source))
    }

    /// A number fastgate cannot hold is an error at its key, never a string or a wrong number.
    fn out_of_range(&mut self, text: &str, source: &Source, at: &str) {
        let diag = Diagnostic::error(
            &codes::config::BAD_VALUE,
            format!(
                "`{at}`: {text} is out of range; the largest integer is {}",
                i64::MAX
            ),
        );
        self.faults.push(source.place(diag, at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(err[0].code.id, "FG2003");
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(loc.line, Some(2));
    }

    #[test]
    fn an_integer_out_of_range_is_an_error_at_its_key() {
        let text = "a = 1\n[t]\nbig = 9223372036854775808\nlist = [1, 0x8000000000000000]\n";
        let err = parse(text, Path::new("f.toml")).expect_err("out of range");
        let got: Vec<_> = err
            .iter()
            .map(|d| (d.code.id, d.location.as_ref().and_then(|l| l.key.clone())))
            .collect();
        assert_eq!(
            got,
            [
                ("FG2013", Some("t.big".to_owned())),
                ("FG2013", Some("t.list[1]".to_owned()))
            ]
        );
    }
}
