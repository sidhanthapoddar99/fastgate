//! Names that wait for each other in a circle can never start.

use crate::config::de::Sourced;

/// The first circle among `names`, as `a → b → a`, and the entry that leads from its first name to
/// the second. `next` gives what one name waits for.
pub(in crate::config) fn circle<'a>(
    names: impl IntoIterator<Item = &'a str>,
    next: impl Fn(&str) -> &'a [Sourced<String>],
) -> Option<(String, &'a Sourced<String>)> {
    let mut walk = Walk {
        next,
        way: Vec::new(),
        settled: Vec::new(),
    };
    names.into_iter().find_map(|name| walk.from(name))
}

struct Walk<'a, F> {
    next: F,
    /// The names from the first one to here, each with the entry that leads on.
    way: Vec<(&'a str, &'a Sourced<String>)>,
    settled: Vec<&'a str>,
}

impl<'a, F: Fn(&str) -> &'a [Sourced<String>]> Walk<'a, F> {
    fn from(&mut self, name: &'a str) -> Option<(String, &'a Sourced<String>)> {
        if let Some(start) = self.way.iter().position(|(at, _)| *at == name) {
            let names = self.way[start..].iter().map(|(at, _)| *at);
            let names: Vec<_> = names.chain([name]).collect();
            return Some((names.join(" → "), self.way[start].1));
        }
        if self.settled.contains(&name) {
            return None;
        }
        for entry in (self.next)(name) {
            self.way.push((name, entry));
            let circle = self.from(&entry.value);
            self.way.pop();
            if circle.is_some() {
                return circle;
            }
        }
        self.settled.push(name);
        None
    }
}
