//! YAML as JSON values, with every scalar as its text: a version such as `1.10` must not become a
//! number.

use saphyr_parser::{Event, Parser, StrInput};
use serde_json::{Map, Value};

/// No lockfile is nested deeper.
const DEEPEST: usize = 32;

/// The last document of `text`. pnpm 11 writes its own settings as a document before the packages.
pub(super) fn read(text: &str) -> Result<Value, String> {
    last(Reader(Parser::new_from_str(text), false))
}

/// The same for a file that people write. An alias is null, because what it repeats is read where
/// it stands.
pub(super) fn read_with_aliases(text: &str) -> Result<Value, String> {
    last(Reader(Parser::new_from_str(text), true))
}

fn last(mut reader: Reader<'_>) -> Result<Value, String> {
    let mut last = Value::Null;
    loop {
        match reader.next()? {
            Event::StreamEnd => return Ok(last),
            Event::DocumentStart(_) => {
                let first = reader.next()?;
                last = reader.value(first, 0)?;
            }
            _ => {}
        }
    }
}

struct Reader<'a>(Parser<'a, StrInput<'a>>, bool);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<Event<'a>, String> {
        match self.0.next() {
            Some(Ok((event, _))) => Ok(event),
            Some(Err(e)) => Err(format!("it is not YAML: {e}")),
            None => Ok(Event::StreamEnd),
        }
    }

    fn value(&mut self, event: Event<'a>, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return Err("it is nested too deeply".to_owned());
        }
        match event {
            Event::Scalar(text, ..) => Ok(Value::String(text.into_owned())),
            Event::SequenceStart(..) => {
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        Event::SequenceEnd => return Ok(Value::Array(items)),
                        item => items.push(self.value(item, depth + 1)?),
                    }
                }
            }
            Event::MappingStart(..) => {
                let mut map = Map::new();
                loop {
                    let key = match self.next()? {
                        Event::MappingEnd => return Ok(Value::Object(map)),
                        Event::Scalar(key, ..) => key.into_owned(),
                        _ => return Err("it has a key that is not a text".to_owned()),
                    };
                    let value = self.next()?;
                    map.insert(key, self.value(value, depth + 1)?);
                }
            }
            Event::Alias(_) if self.1 => Ok(Value::Null),
            _ => Err("it uses a part of YAML that lockfiles do not".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_stay_text_and_the_last_document_counts() {
        let read = read("a: 1\n---\nv: 1.10\nlist: [true, x]\nempty:\n").expect("reads");
        let expected = serde_json::json!({ "v": "1.10", "list": ["true", "x"], "empty": "~" });
        assert_eq!(read["v"], expected["v"]);
        assert_eq!(read["list"], expected["list"]);
        assert!(super::read("a: *b").is_err());
        assert!(super::read("a: [").is_err());
        assert_eq!(super::read("").expect("reads"), Value::Null);
    }
}
