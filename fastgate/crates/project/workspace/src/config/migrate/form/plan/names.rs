//! The names of the groups of tests. An old target's name holds its boundary and the word `test`,
//! and a new one stands under both.

/// The names of `targets` in the boundary `boundary`, in the same order, each one once.
pub(in crate::config::migrate::form) fn groups(boundary: &str, targets: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for target in targets {
        let short = if targets.len() == 1 && generic(target, boundary) {
            "unit".to_owned()
        } else {
            short(target, boundary)
        };
        let more = (2..).map(|n| format!("{target}-{n}"));
        let mut tries = [short, (*target).to_owned()].into_iter().chain(more);
        names.extend(tries.find(|name| !names.contains(name)));
    }
    names
}

/// Whether the target's name says nothing but which boundary it tests.
fn generic(target: &str, boundary: &str) -> bool {
    short(target, boundary) == "unit"
}

fn short(target: &str, boundary: &str) -> String {
    let mut words: Vec<&str> = target.split('-').collect();
    if words.first() == Some(&"test") {
        words.remove(0);
    }
    if matches!(words.last(), Some(&("test" | "tests"))) {
        words.pop();
    }
    for own in boundary.split('-') {
        if words.first() == Some(&own) {
            words.remove(0);
        }
    }
    if words.is_empty() {
        return "unit".to_owned();
    }
    words.join("-")
}

/// The name of a second run of the same check: what it does not share with the first one.
pub(in crate::config::migrate::form) fn also(first: &str, other: &str) -> String {
    let first: Vec<&str> = first.split('-').collect();
    let words: Vec<&str> = other.split('-').collect();
    let shared = first.iter().zip(&words).take_while(|(a, b)| a == b).count();
    match words[shared.min(words.len())..].join("-") {
        rest if rest.is_empty() => other.to_owned(),
        rest => rest,
    }
}

#[cfg(test)]
mod tests {
    use super::{also, groups};

    #[test]
    fn a_name_leaves_out_its_boundary() {
        assert_eq!(groups("base", &["test-base"]), ["unit"]);
        assert_eq!(
            groups("api", &["api-http", "test-api", "http"]),
            ["http", "unit", "http-2"]
        );
    }

    #[test]
    fn a_second_run_is_called_by_its_difference() {
        assert_eq!(also("clippy", "clippy-macos"), "macos");
        assert_eq!(also("web-lint", "types"), "types");
    }
}
