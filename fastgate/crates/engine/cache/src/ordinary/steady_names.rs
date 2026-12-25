//! What of a case's name says which case it is. A runner makes a name from the values of a case, and
//! two things in it are other at each start over the same files: where a value lies in memory, and
//! the order in which a set gives its members.

use std::borrow::Cow;

/// What stands before an address where Python shows an object, as in `<Foo object at 0x7f1c…>`.
const AT: &str = " at 0x";

/// How many digits make a number behind [`AT`] an address.
const ADDRESS: usize = 8;

/// How an address starts where Rust shows a pointer, as in `Py(0x000000003905c2c0)`: with all of its
/// [`POINTER`] digits, and the first four are never used. Any other number is a value of the case.
const PADDED: &str = "0x0000";
const POINTER: usize = 16;

/// `name` without its addresses, and with the members of each `{…}` in one order. Borrowed when it
/// holds nothing that can move. A set that stands in order already can still move.
pub(super) fn steady_name(name: &str) -> Cow<'_, str> {
    if !name.contains(AT) && !name.contains(PADDED) && !name.contains('{') {
        return Cow::Borrowed(name);
    }
    let steady = ordered(&without_addresses(name));
    match steady == name && !name.contains('{') {
        true => Cow::Borrowed(name),
        false => Cow::Owned(steady),
    }
}

fn without_addresses(name: &str) -> String {
    let (mut out, mut rest) = (String::new(), name);
    while let Some(at) = rest.find("0x") {
        let (before, number) = rest.split_at(at + "0x".len());
        let count = number.bytes().take_while(u8::is_ascii_hexdigit).count();
        let (digits, after) = number.split_at(count);
        let is_address = before.ends_with(AT) && count >= ADDRESS
            || rest[at..].starts_with(PADDED) && count == POINTER;
        out.push_str(before);
        out.push_str(if is_address { "" } else { digits });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A bracket or a quote in a name that is not closed yet, and the text in it. Only that of a brace
/// has more than one member.
struct Open {
    by: char,
    members: Vec<String>,
}

impl Open {
    fn new(by: char) -> Self {
        Self {
            by,
            members: vec![String::new()],
        }
    }

    fn closes(&self, letter: char) -> bool {
        letter
            == match self.by {
                '{' => '}',
                '(' => ')',
                '[' => ']',
                quote => quote,
            }
    }

    fn quotes(&self) -> bool {
        matches!(self.by, '\'' | '"')
    }

    fn add(&mut self, text: &str) {
        let last = self.members.last_mut();
        last.expect("at least one member").push_str(text);
    }
}

/// `name` with the members of each `{…}` sorted, the inner ones first. A comma in a bracket or a
/// quote within the braces parts no members. A brace without its other half stays as it is.
fn ordered(name: &str) -> String {
    let mut whole = String::new();
    let mut open: Vec<Open> = Vec::new();
    let mut escaped = false;
    for letter in name.chars() {
        let mut bytes = [0; 4];
        let text = letter.encode_utf8(&mut bytes);
        let Some(last) = open.last_mut() else {
            match letter {
                '{' => open.push(Open::new(letter)),
                _ => whole.push(letter),
            }
            continue;
        };
        let literal = std::mem::take(&mut escaped);
        match letter {
            _ if literal => last.add(text),
            _ if last.closes(letter) => {
                let mut closed = open.pop().expect("the last one");
                if letter == '}' {
                    closed
                        .members
                        .iter_mut()
                        .for_each(|member| *member = member.trim().to_owned());
                    closed.members.sort_unstable();
                }
                let text = format!("{}{}{letter}", closed.by, closed.members.join(","));
                match open.last_mut() {
                    Some(above) => above.add(&text),
                    None => whole.push_str(&text),
                }
            }
            _ if last.quotes() => {
                escaped = letter == '\\';
                last.add(text);
            }
            '{' | '(' | '[' | '\'' | '"' => open.push(Open::new(letter)),
            ',' if last.by == '{' => last.members.push(String::new()),
            _ => last.add(text),
        }
    }
    for left in open {
        whole.push(left.by);
        whole.push_str(&left.members.join(","));
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn same(one: &str, other: &str, wanted: bool) {
        assert_eq!(
            steady_name(one) == steady_name(other),
            wanted,
            "{one} and {other}"
        );
    }

    #[test]
    fn only_an_address_and_the_order_of_a_set_move_by_themselves() {
        same(
            "t.py::test_a[<Foo object at 0x7173675a9160>-1]",
            "t.py::test_a[<Foo object at 0x73c4b47b5400>-1]",
            true,
        );
        same(
            "t.py::test_a[{1, b'3', '2'}-({'a': 1}, None, {'c', 'b'})]",
            "t.py::test_a[{'2', 1, b'3'}-({'a': 1}, None, {'b', 'c'})]",
            true,
        );
        // Pydantic shows a serializer of Rust's in a name, where `\n` stands as two letters.
        let shown = |address: &str, fields: &str| {
            format!(
                r"test_any.py test_any_python[MyModel({{'a': 1, 's': Serializer(Model {{\n    class: Py(\n        {address},\n    ),\n    by_name: {{{fields}\n    }},\n}})}})-{{'a': 1}}]"
            )
        };
        same(
            &shown("0x000000003905c2c0", r#"\n "a": 0,\n "b": 1,"#),
            &shown("0x00007d9a2ea546b0", r#"\n "b": 1,\n "a": 0,"#),
            true,
        );
        same("test[{(1, {3, 4}), 2}]", "test[{2, (1, {4, 3})}]", true);
        same("test[{'a, b', \"it's\"}]", "test[{\"it's\", 'a, b'}]", true);
        same("test[{f(x, y), [1, 2]}]", "test[{[1, 2], f(x, y)}]", true);
        for (one, other) in [
            (
                "test[<Foo at 0x7173675a9160>]",
                "test[<Bar at 0x7173675a9160>]",
            ),
            ("test[0x10]", "test[0x20]"),
            ("test[0xdeadbeef]", "test[0xcafebabe]"),
            ("test[0x0000beef]", "test[0x0000babe]"),
            ("test[0xdeadbeefdeadbeef]", "test[0xcafebabecafebabe]"),
            ("test[format 0xdeadbeef]", "test[format 0xcafebabe]"),
            ("test[{(1, 2), (3, 4)}]", "test[{(1, 4), (3, 2)}]"),
            ("test[{[1, 2], [3, 4]}]", "test[{[1, 4], [3, 2]}]"),
            ("test[{'a, b', 'c, d'}]", "test[{'a, d', 'c, b'}]"),
            (r"test[{'\', a', 'b'}]", r"test[{'\', b', 'a'}]"),
            ("test[{1, 2}]", "test[{1, 3}]"),
            ("test[{1, 2}]", "test[{1, 2, 2}]"),
            ("test[{'a': 1, 'b': 2}]", "test[{'a': 2, 'b': 1}]"),
            ("test[a, b]", "test[b, a]"),
            ("adds 1 to 2", "adds 2 to 1"),
            ("test[{a, b]", "test[{b, a]"),
            ("test[a}, b]", "test[b}, a]"),
        ] {
            same(one, other, false);
        }
    }

    #[test]
    fn a_name_in_which_nothing_moves_costs_nothing() {
        for name in ["a::b", "t.py::test[1-2]", "test[0xdeadbeef]"] {
            assert!(matches!(steady_name(name), Cow::Borrowed(_)), "{name}");
        }
    }
}
