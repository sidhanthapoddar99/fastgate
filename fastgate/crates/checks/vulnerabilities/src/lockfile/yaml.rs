//! YAML with every scalar as its text, because a version such as `1.10` must not become a number:
//! as one JSON value, or each scalar with its place.

use saphyr_parser::{Event, Parser, StrInput};
use serde_json::{Map, Value};

/// No lockfile is nested deeper.
const DEEPEST: usize = 32;
const TOO_DEEP: &str = "it is nested too deeply";

/// Gives each scalar of `text` to `seen`: the keys that lead to it, where an item of a list is `-`,
/// its text and its line. What an alias repeats was given where it stands.
pub(super) fn scalars(
    text: &str,
    mut seen: impl FnMut(&[String], &str, usize),
) -> Result<(), String> {
    let mut reader = Reader(Parser::new_from_str(text));
    let mut keys = Vec::new();
    loop {
        match reader.next()?.0 {
            Event::StreamEnd => return Ok(()),
            Event::DocumentStart(_) => {
                let first = reader.next()?;
                reader.each(first, &mut keys, &mut seen)?;
            }
            _ => {}
        }
    }
}

/// The last document of `text`. pnpm 11 writes its own settings as a document before the packages.
pub(super) fn read(text: &str) -> Result<Value, String> {
    let mut reader = Reader(Parser::new_from_str(text));
    let mut last = Value::Null;
    loop {
        match reader.next()?.0 {
            Event::StreamEnd => return Ok(last),
            Event::DocumentStart(_) => {
                let first = reader.next()?.0;
                last = reader.value(first, 0)?;
            }
            _ => {}
        }
    }
}

struct Reader<'a>(Parser<'a, StrInput<'a>>);

impl<'a> Reader<'a> {
    /// The next event with its line.
    fn next(&mut self) -> Result<(Event<'a>, usize), String> {
        match self.0.next() {
            Some(Ok((event, span))) => Ok((event, span.start.line())),
            Some(Err(e)) => Err(format!("it is not YAML: {e}")),
            None => Ok((Event::StreamEnd, 0)),
        }
    }

    fn each(
        &mut self,
        (event, line): (Event<'a>, usize),
        keys: &mut Vec<String>,
        seen: &mut impl FnMut(&[String], &str, usize),
    ) -> Result<(), String> {
        if keys.len() > DEEPEST {
            return Err(TOO_DEEP.to_owned());
        }
        match event {
            Event::Scalar(text, ..) => seen(keys.as_slice(), text.as_ref(), line),
            Event::Alias(_) => {}
            Event::SequenceStart(..) => loop {
                let item = self.next()?;
                if matches!(item.0, Event::SequenceEnd) {
                    break;
                }
                keys.push("-".to_owned());
                self.each(item, keys, seen)?;
                keys.pop();
            },
            Event::MappingStart(..) => {
                while let Some(key) = self.key()? {
                    let value = self.next()?;
                    keys.push(key);
                    self.each(value, keys, seen)?;
                    keys.pop();
                }
            }
            _ => return Err("it ends early".to_owned()),
        }
        Ok(())
    }

    /// The next key of a mapping, or `None` at its end.
    fn key(&mut self) -> Result<Option<String>, String> {
        match self.next()?.0 {
            Event::MappingEnd => Ok(None),
            Event::Scalar(key, ..) => Ok(Some(key.into_owned())),
            _ => Err("it has a key that is not a text".to_owned()),
        }
    }

    fn value(&mut self, event: Event<'a>, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return Err(TOO_DEEP.to_owned());
        }
        match event {
            Event::Scalar(text, ..) => Ok(Value::String(text.into_owned())),
            Event::SequenceStart(..) => {
                let mut items = Vec::new();
                loop {
                    match self.next()?.0 {
                        Event::SequenceEnd => return Ok(Value::Array(items)),
                        item => items.push(self.value(item, depth + 1)?),
                    }
                }
            }
            Event::MappingStart(..) => {
                let mut map = Map::new();
                while let Some(key) = self.key()? {
                    let value = self.next()?.0;
                    map.insert(key, self.value(value, depth + 1)?);
                }
                Ok(Value::Object(map))
            }
            _ => Err("it uses a part of YAML that lockfiles do not".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_scalar_comes_with_its_keys_and_its_line_and_an_alias_once() {
        let text = "a: &x\n  - b: 1\n  - [2]\nc: *x\n---\nd: |\n  long\n  text\n";
        let mut all = Vec::new();
        scalars(text, |keys, text, line| {
            all.push((keys.join("/"), text.to_owned(), line));
        })
        .expect("reads");
        let all: Vec<_> = (all.iter())
            .map(|(keys, text, line)| (keys.as_str(), text.as_str(), *line))
            .collect();
        let expected = [
            ("a/-/b", "1", 2),
            ("a/-/-", "2", 3),
            ("d", "long\ntext\n", 6),
        ];
        assert_eq!(all, expected);
        assert!(scalars("a: [", |_, _, _| {}).is_err());
    }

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
