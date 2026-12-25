//! Read the event stream once, before an anchor or duplicate key can be expanded away.
//! Keep locations on both keys and values for the shared config diagnostics.

use super::{Entry, Node, Table, Value, source::Source};
use fastgate_diag::{Diagnostic, Result, codes};
use saphyr::Scalar;
use saphyr_parser::{Event, Marker, Parser, ScalarStyle, StrInput};
use std::path::Path;

const ALIAS: &str = "YAML anchors and aliases are not allowed. Quote a glob starting with * (for example, '*.sql').";

const QUOTES: &str = "A text with one of `{ } [ ] , *` in it needs quotes, such as \"src/{a,b}.ts\".";

fn fault(at: &Source, message: &str) -> Box<Diagnostic> {
    at.place(Diagnostic::error(&codes::config::BAD_VALUE, message), "")
        .boxed()
}

fn source(file: &Path, mark: Marker) -> Source {
    Source::File {
        file: file.to_owned(),
        line: mark.line() as u32,
        column: mark.col() as u32 + 1,
    }
}

/// One file of the project's folder in the new form: a mapping, or a list for `skip.yaml`. A file
/// with nothing in it is an empty mapping.
pub(in crate::config) fn parse_file(text: &str, file: &Path) -> Result<Node> {
    let mut reader = Reader {
        file,
        parser: Parser::new_from_str(text),
        keeps_text: true,
    };
    reader.next()?; // StreamStart
    let (start, at) = reader.next()?;
    if !matches!(start, Event::DocumentStart(_)) {
        return Ok(Node::new(Value::Table(Table::default()), top_of(file)));
    }
    let first = reader.next()?;
    if matches!(first.0, Event::Scalar(..)) {
        return Err(fault(&at, "expected `key: value` lines"));
    }
    let node = reader.node(first, 0)?;
    reader.next()?; // DocumentEnd
    let (end, at) = reader.next()?;
    if !matches!(end, Event::StreamEnd) {
        return Err(fault(&at, "expected only one YAML document in a file"));
    }
    Ok(node)
}

fn top_of(file: &Path) -> Source {
    Source::File {
        file: file.to_owned(),
        line: 1,
        column: 1,
    }
}

pub(in crate::config) fn parse(text: &str, file: &Path) -> Result<Node> {
    let mut reader = Reader {
        file,
        parser: Parser::new_from_str(text),
        keeps_text: false,
    };
    reader.next()?; // StreamStart
    let (start, at) = reader.next()?;
    if !matches!(start, Event::DocumentStart(_)) {
        return Err(fault(&at, "expected one YAML resource mapping"));
    }
    let first = reader.next()?;
    let node = reader.node(first, 0)?;
    if node.table().is_none() {
        return Err(fault(
            &node.source,
            "expected a YAML mapping of resource settings",
        ));
    }
    reader.next()?; // DocumentEnd
    let (end, at) = reader.next()?;
    if !matches!(end, Event::StreamEnd) {
        return Err(fault(
            &at,
            "expected only one YAML document per resource file",
        ));
    }
    Ok(node)
}

/// A key with nothing after it, as in `limit:` or in `{seed}`.
fn empty(event: &Event<'_>) -> bool {
    matches!(event, Event::Scalar(text, ScalarStyle::Plain, _, None) if matches!(&**text, "" | "~" | "null"))
}

struct Reader<'a> {
    file: &'a Path,
    parser: Parser<'a, StrInput<'a>>,
    /// A bare number or true/false keeps its text, for a key that wants a text.
    keeps_text: bool,
}

type Item<'a> = (Event<'a>, Source);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<Item<'a>> {
        let (event, span) = self
            .parser
            .next()
            .ok_or_else(|| {
                fault(
                    &source(self.file, Marker::new(0, 1, 0)),
                    "unexpected end of YAML",
                )
            })?
            .map_err(|error| {
                let info = error.info();
                let why = if info.contains("anchor") || info.contains("alias") {
                    ALIAS.to_owned()
                } else if info.contains("flow") {
                    format!("{info}. {QUOTES}")
                } else {
                    info.to_owned()
                };
                fault(&source(self.file, *error.marker()), &why)
            })?;
        let at = source(self.file, span.start);
        match event {
            Event::Alias(_)
            | Event::Scalar(_, _, 1.., _)
            | Event::MappingStart(1.., _)
            | Event::SequenceStart(1.., _) => Err(fault(&at, ALIAS)),
            _ => Ok((event, at)),
        }
    }

    fn node(&mut self, (event, at): Item<'a>, depth: usize) -> Result<Node> {
        if depth > 64 {
            return Err(fault(&at, "YAML nesting is too deep"));
        }
        let mut written = None;
        let value = match event {
            Event::MappingStart(..) => self.mapping(depth + 1)?,
            Event::SequenceStart(..) => self.sequence(depth + 1)?,
            Event::Scalar(text, style, _, tag) => {
                let bare = text.to_string();
                match Scalar::parse_from_cow_and_metadata(text, style, tag.as_ref()) {
                    Some(Scalar::Boolean(b)) => {
                        written = Some(bare);
                        Value::Bool(b)
                    }
                    Some(Scalar::Integer(i)) => {
                        written = Some(bare);
                        Value::Integer(i)
                    }
                    Some(Scalar::FloatingPoint(n)) => {
                        written = Some(bare);
                        Value::Float(n.0)
                    }
                    Some(Scalar::String(s)) => Value::String(s.into_owned()),
                    Some(Scalar::Null) => {
                        return Err(fault(&at, "expected a value, found YAML null"));
                    }
                    None => return Err(fault(&at, "invalid tagged YAML value")),
                }
            }
            _ => return Err(fault(&at, "expected a YAML value")),
        };
        let mut node = Node::new(value, at);
        node.written = written.filter(|_| self.keeps_text);
        Ok(node)
    }

    fn mapping(&mut self, depth: usize) -> Result<Value> {
        let mut table = Table::default();
        loop {
            let item = self.next()?;
            if matches!(item.0, Event::MappingEnd) {
                return Ok(Value::Table(table));
            }
            let key = self.node(item, depth)?;
            let key_source = key.source;
            let Value::String(name) = key.value else {
                return Err(fault(
                    &key_source,
                    "expected a string key in a YAML mapping",
                ));
            };
            if table.entries.contains_key(&name) {
                return Err(fault(&key_source, &format!("duplicate YAML key `{name}`")));
            }
            let item = self.next()?;
            if self.keeps_text && empty(&item.0) {
                return Err(fault(
                    &key_source,
                    &format!(
                        "`{name}` has no value. If `{{{name}}}` stands for a value of `args`, `request` or `env`, write it in quotes: \"{{{name}}}\""
                    ),
                ));
            }
            let node = self.node(item, depth)?;
            table.entries.insert(name, Entry { key_source, node });
        }
    }

    fn sequence(&mut self, depth: usize) -> Result<Value> {
        let mut items = Vec::new();
        loop {
            let item = self.next()?;
            if matches!(item.0, Event::SequenceEnd) {
                return Ok(Value::Array(items));
            }
            let mut node = self.node(item, depth)?;
            node.local_index = Some(items.len());
            items.push(node);
        }
    }
}
