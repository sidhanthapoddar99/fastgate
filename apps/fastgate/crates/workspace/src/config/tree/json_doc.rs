//! Plain JSON text into a [`Node`] tree, with the line and column of every key and value.
//!
//! The extra JSON is written by tools, so it is read strictly: no comments, no trailing commas, no
//! repeated keys and no `null`. Each of these would otherwise leave a value whose meaning is a guess.

use crate::config::tree::source::LineIndex;
use crate::config::tree::{Entry, Node, Table, Value, join_index, join_key};
use fastgate_diag::{Diagnostic, codes};
use jsonc_parser::ast;
use jsonc_parser::common::Ranged;
use jsonc_parser::{CollectOptions, ParseOptions};
use std::path::Path;

/// Parses one JSON document. `file` is the path every source in the tree names.
pub fn parse(text: &str, file: &Path) -> fastgate_diag::Result<Node> {
    let index = LineIndex::new(text);
    let strict = ParseOptions {
        allow_comments: false,
        allow_loose_object_property_names: false,
        allow_trailing_commas: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    };
    let syntax = |offset: usize, message: String| {
        let diag = Diagnostic::error(
            &codes::config::JSON_SYNTAX,
            format!("{} is not valid JSON: {message}", file.display()),
        );
        index.source(file, offset).place(diag, "")
    };
    if let Some((offset, message)) = super::json_strict::first_fault(text) {
        return Err(syntax(offset, message).into());
    }
    let parsed = jsonc_parser::parse_to_ast(text, &CollectOptions::default(), &strict)
        .map_err(|err| syntax(err.range().start, err.kind().to_string()))?;
    let value = parsed
        .value
        .ok_or_else(|| syntax(0, "the file holds no value".into()))?;
    Reader {
        index: &index,
        file,
        syntax: &syntax,
    }
    .node(value, "")
}

struct Reader<'a, F> {
    index: &'a LineIndex<'a>,
    file: &'a Path,
    syntax: &'a F,
}

impl<F: Fn(usize, String) -> Diagnostic> Reader<'_, F> {
    /// A syntax fault at `offset`, naming the dotted key it belongs to.
    fn fault(&self, offset: usize, at: &str, message: String) -> Diagnostic {
        let mut diag = (self.syntax)(offset, format!("`{at}`: {message}"));
        if let Some(loc) = &mut diag.location {
            loc.key = Some(at.to_owned());
        }
        diag
    }

    fn node(&self, v: ast::Value<'_>, at: &str) -> fastgate_diag::Result<Node> {
        let start = v.range().start;
        let source = self.index.source(self.file, start);
        let value = match v {
            ast::Value::StringLit(s) => Value::String(s.value.into_owned()),
            ast::Value::NumberLit(n) => match n.value.parse::<i64>() {
                Ok(i) => Value::Integer(i),
                Err(_) => Value::Float(n.value.parse().unwrap_or(f64::NAN)),
            },
            ast::Value::BooleanLit(b) => Value::Bool(b.value),
            ast::Value::NullKeyword(_) => {
                return Err(self
                    .fault(
                        start,
                        at,
                        "`null` is not a value any key takes; remove the key instead".into(),
                    )
                    .into());
            }
            ast::Value::Array(a) => Value::Array(
                a.elements
                    .into_iter()
                    .enumerate()
                    .map(|(i, e)| {
                        self.node(e, &join_index(at, i)).map(|n| Node {
                            local_index: Some(i),
                            ..n
                        })
                    })
                    .collect::<Result<_, _>>()?,
            ),
            ast::Value::Object(o) => Value::Table(self.table(o, at)?),
        };
        Ok(Node::new(value, source))
    }

    fn table(&self, o: ast::Object<'_>, at: &str) -> fastgate_diag::Result<Table> {
        let mut table = Table::default();
        for prop in o.properties {
            let key_start = prop.name.range().start;
            let name = prop.name.into_string();
            let key = join_key(at, &name);
            let entry = Entry {
                key_source: self.index.source(self.file, key_start),
                node: self.node(prop.value, &key)?,
            };
            if table.entries.insert(name, entry).is_some() {
                return Err(self
                    .fault(key_start, &key, "the key is repeated".into())
                    .into());
            }
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::source::Source;

    #[test]
    fn values_keep_line_and_column() {
        let text = "{\n  \"defaults\": {\n    \"tier\": \"heavy\"\n  }\n}\n";
        let root = parse(text, Path::new("x.json")).expect("parses");
        let tier = root.at(&["defaults", "tier"]).expect("tier");
        assert_eq!(tier.value, Value::String("heavy".into()));
        assert_eq!(
            tier.source,
            Source::File {
                file: "x.json".into(),
                line: 3,
                column: 13
            }
        );
    }

    #[test]
    fn comments_repeats_trailing_commas_and_null_fail() {
        for bad in [
            "{ // c\n}",
            "{\"a\": 1, \"a\": 2}",
            "{\"a\": [1,],}",
            "{\"a\": null}",
            "",
        ] {
            let err = parse(bad, Path::new("x.json")).expect_err(bad);
            assert_eq!(err.code.id, "FG2004", "{bad}");
            assert!(err.location.is_some(), "{bad}");
        }
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn a_null_or_a_repeated_key_names_its_dotted_key() {
        for (text, key) in [
            ("{\"defaults\": {\"tier\": null}}", "defaults.tier"),
            (
                "{\"rule\": [{\"paths\": [\"a\", null]}]}",
                "rule[0].paths[1]",
            ),
            (
                "{\"target\": {\"t\": {\"rung\": \"lint\", \"rung\": \"test\"}}}",
                "target.t.rung",
            ),
        ] {
            let err = parse(text, Path::new("x.json")).expect_err(text);
            let loc = err.location.as_ref().expect("located");
            assert_eq!(loc.key.as_deref(), Some(key), "{text}");
            assert!(err.cause.contains(&format!("`{key}`")), "{}", err.cause);
        }
    }
}
