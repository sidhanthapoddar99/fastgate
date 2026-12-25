//! A YAML text with the place of every key and value in it, so that one of them can be changed
//! without writing the others again.

use super::ByHand;
use saphyr::Scalar;
use saphyr_parser::{Event, Parser, Span, StrInput};
use serde_json::{Map, Value as Json};

/// A value and where it stands, in bytes. A value over several lines ends where its last part does.
#[derive(Debug)]
pub(super) struct Place {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) line: usize,
    pub(super) held: Held,
}

/// `flow`: written with brackets.
#[derive(Debug)]
pub(super) enum Held {
    One(Json),
    List { flow: bool, items: Vec<Place> },
    Map { flow: bool, fields: Vec<Field> },
}

/// One setting.
#[derive(Debug)]
pub(super) struct Field {
    pub(super) name: String,
    pub(super) start: usize,
    /// Where the key itself ends, before its colon.
    pub(super) end: usize,
    pub(super) line: usize,
    pub(super) value: Place,
}

impl Place {
    pub(super) fn plain(&self) -> Json {
        match &self.held {
            Held::One(value) => value.clone(),
            Held::List { items, .. } => items.iter().map(Self::plain).collect(),
            Held::Map { fields, .. } => {
                let each = |field: &Field| (field.name.clone(), field.value.plain());
                Json::Object(fields.iter().map(each).collect::<Map<_, _>>())
            }
        }
    }
}

/// The settings in `text`, or `None` when it holds nothing but comments.
pub(super) fn read(text: &str) -> Result<Option<Place>, ByHand> {
    let mut reader = Reader {
        text,
        bytes: text.char_indices().map(|(at, _)| at).collect(),
        parser: Parser::new_from_str(text),
        line: 1,
    };
    reader.next()?; // StreamStart
    if !matches!(reader.next()?.0, Event::DocumentStart(_)) {
        return Ok(None);
    }
    let first = reader.next()?;
    let root = reader.place(first)?;
    reader.next()?; // DocumentEnd
    if !matches!(reader.next()?.0, Event::StreamEnd) {
        return Err(ByHand::at(reader.line, "the file holds two YAML documents"));
    }
    match root.held {
        Held::Map { .. } => Ok(Some(root)),
        Held::One(Json::Null) => Ok(None),
        _ => Err(ByHand::at(root.line, "the file does not start with a key")),
    }
}

struct Reader<'a> {
    text: &'a str,
    /// Where each character starts. The parser counts characters.
    bytes: Vec<usize>,
    parser: Parser<'a, StrInput<'a>>,
    line: usize,
}

type Item<'a> = (Event<'a>, Span);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<Item<'a>, ByHand> {
        let line = self.line;
        let next = self.parser.next();
        let next = next.ok_or_else(|| ByHand::at(line, "the YAML ends too early"))?;
        let (event, span) = next.map_err(|e| ByHand::at(e.marker().line(), e.info()))?;
        self.line = span.start.line();
        match event {
            Event::Alias(_)
            | Event::Scalar(_, _, 1.., _)
            | Event::SequenceStart(1.., _)
            | Event::MappingStart(1.., _) => {
                Err(ByHand::at(self.line, "the file has a YAML anchor or alias"))
            }
            _ => Ok((event, span)),
        }
    }

    fn byte(&self, character: usize) -> usize {
        self.bytes
            .get(character)
            .copied()
            .unwrap_or(self.text.len())
    }

    fn place(&mut self, (event, span): Item<'a>) -> Result<Place, ByHand> {
        let start = self.byte(span.start.index());
        let line = span.start.line();
        // A list or a map without brackets has none, so its start has no width.
        let flow = !span.is_empty();
        let (held, end) = match event {
            Event::Scalar(text, style, _, tag) => {
                let value = Scalar::parse_from_cow_and_metadata(text, style, tag.as_ref());
                let value = value.ok_or_else(|| ByHand::at(line, "the value has a YAML tag"))?;
                let whole = &self.text[start..self.byte(span.end.index()).max(start)];
                (Held::One(json(value)), start + width(whole))
            }
            Event::SequenceStart(..) => {
                let (items, close) = self.items()?;
                let last = items.last().map_or(start, |item| item.end);
                (Held::List { flow, items }, if flow { close } else { last })
            }
            Event::MappingStart(..) => {
                let (fields, close) = self.fields()?;
                let last = fields.last().map_or(start, |field| field.value.end);
                (Held::Map { flow, fields }, if flow { close } else { last })
            }
            _ => return Err(ByHand::at(line, "a value is missing")),
        };
        Ok(Place {
            start,
            end,
            line,
            held,
        })
    }

    /// The items of a list, and where its bracket closes.
    fn items(&mut self) -> Result<(Vec<Place>, usize), ByHand> {
        let mut items = Vec::new();
        loop {
            let (event, span) = self.next()?;
            if matches!(event, Event::SequenceEnd) {
                return Ok((items, self.byte(span.start.index()) + 1));
            }
            items.push(self.place((event, span))?);
        }
    }

    /// The settings of a map, and where its bracket closes.
    fn fields(&mut self) -> Result<(Vec<Field>, usize), ByHand> {
        let mut fields = Vec::new();
        loop {
            let (event, span) = self.next()?;
            if matches!(event, Event::MappingEnd) {
                return Ok((fields, self.byte(span.start.index()) + 1));
            }
            let key = self.place((event, span))?;
            let Held::One(Json::String(name)) = key.held else {
                return Err(ByHand::at(key.line, "a key is no plain word"));
            };
            let next = self.next()?;
            let mut value = self.place(next)?;
            if matches!(value.held, Held::One(Json::Null)) {
                // A key with nothing behind it ends where the key does.
                (value.start, value.end) = (value.start.max(key.end), key.end);
            }
            fields.push(Field {
                name,
                start: key.start,
                end: key.end,
                line: key.line,
                value,
            });
        }
    }
}

/// The bytes of the value that `text` starts with. The parser's end of a value with quotes has
/// the comment beside it too, and the end of a text over several lines has its last line break.
fn width(text: &str) -> usize {
    let quote = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => quote,
        _ => return text.trim_end().len(),
    };
    let mut skip = false;
    let mut letters = text.char_indices().skip(1).peekable();
    while let Some((at, letter)) = letters.next() {
        let doubled = quote == '\'' && letters.peek().is_some_and(|(_, next)| *next == quote);
        match letter {
            _ if skip => skip = false,
            '\\' if quote == '"' => skip = true,
            _ if letter == quote && doubled => skip = true,
            _ if letter == quote => return at + 1,
            _ => {}
        }
    }
    text.trim_end().len()
}

fn json(value: Scalar<'_>) -> Json {
    match value {
        Scalar::Null => Json::Null,
        Scalar::Boolean(on) => on.into(),
        Scalar::Integer(number) => number.into(),
        Scalar::FloatingPoint(number) => number.0.into(),
        Scalar::String(text) => text.into_owned().into(),
    }
}
