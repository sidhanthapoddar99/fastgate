//! What of a case's name says which case it is. A runner makes a name from the values of a case, and
//! two things in it are other at each start over the same files: where a value lies in memory, and
//! the order in which a set gives its members.

use std::borrow::Cow;

/// How many digits after `0x` make a number an address. A shorter one is a value of the test.
const ADDRESS: usize = 8;

/// `name` without its addresses, and with the members of each `{…}` in one order. Borrowed when it
/// holds nothing that can move. A set that stands in order already can still move.
pub(super) fn steady_name(name: &str) -> Cow<'_, str> {
    if !name.contains("0x") && !name.contains('{') {
        return Cow::Borrowed(name);
    }
    let steady = ordered(&without_addresses(name));
    match steady == name && !name.contains('{') {
        true => Cow::Borrowed(name),
        false => Cow::Owned(steady),
    }
}

fn without_addresses(name: &str) -> String {
    let mut parts = name.split("0x");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let digits = part.bytes().take_while(u8::is_ascii_hexdigit).count();
        out.push_str("0x");
        out.push_str(if digits < ADDRESS {
            part
        } else {
            &part[digits..]
        });
    }
    out
}

/// `name` with the members of each `{…}` sorted, the inner ones first. A brace without its other
/// half stays as it is.
fn ordered(name: &str) -> String {
    // The text of each open brace so far, as its members. The first is the name itself.
    let mut open = vec![vec![String::new()]];
    for letter in name.chars() {
        let inside = open.len() > 1;
        match letter {
            '{' => open.push(vec![String::new()]),
            '}' if inside => {
                let mut members = open.pop().unwrap_or_default();
                for member in &mut members {
                    *member = member.trim().to_owned();
                }
                members.sort_unstable();
                add(&mut open, &format!("{{{}}}", members.join(",")));
            }
            ',' if inside => open.last_mut().expect("an open brace").push(String::new()),
            _ => add(&mut open, letter.encode_utf8(&mut [0; 4])),
        }
    }
    while open.len() > 1 {
        let members = open.pop().unwrap_or_default();
        add(&mut open, &format!("{{{}", members.join(",")));
    }
    open.concat().concat()
}

fn add(open: &mut [Vec<String>], text: &str) {
    let last = open.last_mut().and_then(|members| members.last_mut());
    last.expect("the name itself").push_str(text);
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
        for (one, other) in [
            (
                "test[<Foo at 0x7173675a9160>]",
                "test[<Bar at 0x7173675a9160>]",
            ),
            ("test[0x10]", "test[0x20]"),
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
        for name in ["a::b", "t.py::test[1-2]", "test[0x10]"] {
            assert!(matches!(steady_name(name), Cow::Borrowed(_)), "{name}");
        }
    }
}
