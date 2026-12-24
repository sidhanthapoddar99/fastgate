//! What of a case's name says which case it is. A runner makes a name from the values of a case, and
//! two things in it are other at each start over the same files: where a value lies in memory, and
//! the order in which a set gives its members.

use std::borrow::Cow;

/// What stands before an address where Python shows an object, as in `<Foo object at 0x7f1c…>`. A
/// number anywhere else is a value of the case.
const AT: &str = " at 0x";

/// How many digits make a number an address.
const ADDRESS: usize = 8;

/// `name` without its addresses, and with the members of each `{…}` in one order. Borrowed when it
/// holds nothing that can move. A set that stands in order already can still move.
pub(super) fn steady_name(name: &str) -> Cow<'_, str> {
    if !name.contains(AT) && !name.contains('{') {
        return Cow::Borrowed(name);
    }
    let steady = ordered(&without_addresses(name));
    match steady == name && !name.contains('{') {
        true => Cow::Borrowed(name),
        false => Cow::Owned(steady),
    }
}

fn without_addresses(name: &str) -> String {
    let mut parts = name.split(AT);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let digits = part.bytes().take_while(u8::is_ascii_hexdigit).count();
        out.push_str(AT);
        out.push_str(if digits < ADDRESS {
            part
        } else {
            &part[digits..]
        });
    }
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
