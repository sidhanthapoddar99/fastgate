//! What a tool said when it failed, such as a compiler's first error. Without it every failed build
//! of a target reads the same, whatever is wrong with the code.

use fastgate_diag::{Diagnostic, Location};

/// The longest error a diagnostic repeats, in characters. One line of generated code can be larger
/// than the rest of a report.
const LONGEST: usize = 2_000;

/// The first error a tool reported. Its words must be free of secrets already: a secret cut in
/// two is not found any more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolError {
    /// Such as ``error[E0308]: mismatched types (expected `u32`, found `&str`)``.
    pub text: String,
    pub place: Option<Location>,
}

impl ToolError {
    /// `failure` with this error as its reason and its place.
    pub fn explain(error: Option<Self>, mut failure: Diagnostic) -> Diagnostic {
        let Some(error) = error.filter(|error| !error.text.is_empty()) else {
            return failure;
        };
        let text = cut(error.text);
        failure.cause = format!("{}: {text}", failure.cause);
        failure.tool_error = Some(text);
        failure.location = error.place;
        failure
    }
}

fn cut(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(LONGEST) {
        text.truncate(end);
        text.push_str(&format!("… (cut at {LONGEST} characters)"));
    }
    text
}

/// How linkers name what is wrong, in lowercase.
const LINK_FAULTS: [&str; 7] = [
    "undefined symbol",
    "undefined reference",
    "unresolved external",
    "unable to find library",
    "cannot find -l",
    "library not found",
    "duplicate symbol",
];

/// What the linker found wrong, in its own words, from the lines it printed. The command line and
/// the place in a temporary object file before it differ from run to run, so they are left out.
pub fn link_error<'a>(lines: impl Iterator<Item = &'a str>) -> Option<String> {
    let lines: Vec<&str> = lines.map(str::trim).collect();
    let named = lines.iter().enumerate().find_map(|(at, line)| {
        let lower = line.to_ascii_lowercase();
        let start = LINK_FAULTS.iter().find_map(|fault| lower.find(fault))?;
        let mut text = line[start..].to_owned();
        // Apple's linker names the symbol on the next line.
        if text.ends_with(':')
            && let Some(next) = lines.get(at + 1)
        {
            text = format!("{text} {next}");
        }
        let end = [", referenced", " referenced in "]
            .iter()
            .filter_map(|by| text.find(by))
            .min()
            .unwrap_or(text.len());
        text.truncate(end);
        Some(text)
    });
    named.or_else(|| {
        lines.iter().find_map(|line| {
            let (_, text) = line.split_once("error: ")?;
            // The compiler that started the linker only says that it failed.
            (!text.contains("exit status") && !text.contains("exit code")).then(|| text.to_owned())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::run::TARGET_FAILED;

    #[test]
    fn a_failure_says_the_tools_words_and_keeps_them_apart() {
        let error = ToolError {
            text: "error: no".into(),
            place: Some(Location::file("a.rs").at(1, 2)),
        };
        let failure = Diagnostic::error(&TARGET_FAILED, "no build");
        let said = ToolError::explain(Some(error), failure.clone());
        assert_eq!(said.cause, "no build: error: no");
        assert_eq!(said.tool_error.as_deref(), Some("error: no"));
        assert_eq!(said.location, Some(Location::file("a.rs").at(1, 2)));
        assert_eq!(ToolError::explain(None, failure.clone()), failure);
        assert_eq!(
            ToolError::explain(Some(ToolError::default()), failure.clone()),
            failure
        );
    }

    #[test]
    fn a_long_error_is_cut_at_a_character_and_says_so() {
        let say = |length: usize| {
            let error = ToolError {
                text: "é".repeat(length),
                place: None,
            };
            let said = ToolError::explain(Some(error), Diagnostic::error(&TARGET_FAILED, "x"));
            said.tool_error.expect("the words")
        };
        assert_eq!(say(LONGEST), "é".repeat(LONGEST));
        assert_eq!(
            say(150_000),
            format!("{}… (cut at 2000 characters)", "é".repeat(LONGEST))
        );
    }

    #[test]
    fn a_link_error_is_the_linkers_own_line() {
        for (printed, found) in [
            (
                "= note: \"cc\" \"-m64\" \"/tmp/rustcAbC/a.o\"\n= note: rust-lld: error: undefined \
                 symbol: nope_a\n>>> referenced by lib.rs:3",
                Some("undefined symbol: nope_a"),
            ),
            (
                "/usr/bin/ld: /tmp/a.o: in function `t':\na.rs:(.text+0x35): undefined reference \
                 to `nope_a'\ncollect2: error: ld returned 1 exit status",
                Some("undefined reference to `nope_a'"),
            ),
            (
                "Undefined symbols for architecture arm64:\n  \"_nope_a\", referenced from:",
                Some("Undefined symbols for architecture arm64: \"_nope_a\""),
            ),
            (
                "a.o : error LNK2019: unresolved external symbol nope_a referenced in function t",
                Some("unresolved external symbol nope_a"),
            ),
            (
                "rust-lld: error: unable to find library -lfoo\nrust-lld: error: more",
                Some("unable to find library -lfoo"),
            ),
            (
                "wild: error: cannot open out: denied",
                Some("cannot open out: denied"),
            ),
            ("collect2: error: ld returned 1 exit status", None),
        ] {
            assert_eq!(link_error(printed.lines()).as_deref(), found, "{printed}");
        }
    }
}
