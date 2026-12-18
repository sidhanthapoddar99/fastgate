//! What a package's own source text says about files that Go would not see it open.

use std::path::{Path, PathBuf};

/// Calls that start a program or open a file without Go's `os` package.
const CALLS: [&str; 9] = [
    "StartProcess(",
    "ForkExec(",
    "CreateProcess(",
    "syscall.Exec(",
    "unix.Exec(",
    "syscall.Open(",
    "unix.Open",
    "syscall.CreateFile(",
    "Syscall(",
];

/// Tools that can build or read Go source: the Go tool, and what can start it from a script.
const BUILD_TOOLS: [&str; 5] = ["go", "gofmt", "make", "sh", "bash"];
/// What follows `go ` in a string that has the Go tool read source.
const GO_VERBS: [&str; 7] = ["build", "run", "test", "vet", "list", "generate", "install"];

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Source {
    /// The first of [`CALLS`] found.
    pub call: Option<&'static str>,
    /// The most folders that one path in the text goes up.
    pub up: usize,
    /// Whether a string names a tool that can build or read Go source.
    pub build_tool: bool,
}

impl Source {
    /// Reads `files`. One that cannot be read counts as if it did everything, because nothing is
    /// known of it.
    pub(super) fn read(files: impl Iterator<Item = PathBuf>) -> Self {
        let mut all = Self::default();
        for file in files {
            let one = match std::fs::read(Path::new(&file)) {
                Ok(text) => Self::of(&text),
                Err(_) => Self {
                    call: None,
                    up: usize::MAX,
                    build_tool: true,
                },
            };
            all.call = all.call.or(one.call);
            all.up = all.up.max(one.up);
            all.build_tool |= one.build_tool;
        }
        all
    }

    fn of(text: &[u8]) -> Self {
        let words = String::from_utf8_lossy(text);
        Self {
            call: CALLS.into_iter().find(|call| words.contains(call)),
            up: up(text),
            build_tool: names_build_tool(&words),
        }
    }
}

/// Whether a string in `text` names one of [`BUILD_TOOLS`], by its name or its full path, or a
/// command of the Go tool. What stands between two strings is looked at too, and at worst it has a
/// package run that could have rested.
fn names_build_tool(text: &str) -> bool {
    let names = |said: &str| {
        let full = said.starts_with('/').then(|| said.rsplit('/').next());
        let name = full.flatten().unwrap_or(said);
        let verb = said.strip_prefix("go ");
        BUILD_TOOLS.contains(&name)
            || verb.is_some_and(|said| GO_VERBS.iter().any(|verb| said.starts_with(verb)))
    };
    ['"', '`'].iter().any(|quote| text.split(*quote).any(names))
}

/// The most folders that one path in `text` goes up from where it starts, written as one string
/// (`"../../x"`) or as the parts of one (`"..", "..", "x"`).
fn up(text: &[u8]) -> usize {
    let (mut most, mut run, mut down, mut end) = (0, 0_usize, 0, 0);
    let mut at = 0;
    while let Some(found) = text[at..].windows(2).position(|pair| pair == b"..") {
        let start = at + found;
        at = start + 2;
        let opens = |byte: u8| is_separator(byte) || is_start(byte);
        let before = start.checked_sub(1).map(|i| text[i]);
        let after = text.get(at).copied();
        if !before.is_some_and(opens) || !after.is_some_and(is_separator) {
            continue;
        }
        let joins = |byte: &u8| is_separator(*byte) || *byte == b',' || byte.is_ascii_whitespace();
        if run > 0 && text[end..start].iter().all(joins) {
            run += 1;
        } else {
            run = 1;
            down = named(&text[..start]);
        }
        end = at;
        most = most.max(run.saturating_sub(down));
    }
    most
}

/// What can follow a `..`: the next part, or the end of the string.
fn is_separator(byte: u8) -> bool {
    matches!(byte, b'"' | b'`' | b'/' | b'\\')
}

/// What can stand before a path's first part.
fn is_start(byte: u8) -> bool {
    matches!(byte, b'"' | b'`' | b'=' | b':' | b'(') || byte.is_ascii_whitespace()
}

/// How many folders the path that `before` ends in has gone down. A part that a program fills in
/// counts for none, because it can be empty.
fn named(before: &[u8]) -> usize {
    let start = before
        .iter()
        .rposition(|byte| is_start(*byte))
        .map_or(0, |at| at + 1);
    before[start..]
        .split(|byte| matches!(byte, b'/' | b'\\'))
        .filter(|part| !part.is_empty() && *part != b".")
        .filter(|part| !part.iter().any(|byte| matches!(byte, b'%' | b'$' | b'{')))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_folders_one_path_goes_up() {
        for (text, folders) in [
            (r#"os.ReadFile("../../docs/x.md")"#, 2),
            (r#"filepath.Join("..", "..", "..", "x")"#, 3),
            ("`..\\..\\x`", 2),
            (r#"a("../x"); b("../y")"#, 1),
            (r#"f(args...); "./..."; "a..b"; x[1:]..."#, 0),
            ("// see ../../x", 2),
            ("exec.Command(\"tool -C=../../x\")", 2),
            (r#"dir + "/../../x""#, 2),
            (r#"fmt.Sprintf("%s/../../x", dir)"#, 2),
            (r#""testdata/../../x""#, 1),
            (r#""/foo/graph?/../../bar""#, 0),
        ] {
            assert_eq!(up(text.as_bytes()), folders, "{text}");
        }
    }

    #[test]
    fn finds_a_string_that_names_the_build_tool() {
        for text in [
            r#"exec.Command("go", "build")"#,
            "run(`gofmt`)",
            r#"sh("go test ./...")"#,
            "sh(`go generate`)",
            r#"exec.Command("make", "server")"#,
            r#"exec.Command("bash", "build.sh")"#,
            r#"exec.Command("/bin/sh", "-c", script)"#,
            r#"exec.Command("/usr/local/go/bin/go", "build")"#,
        ] {
            assert!(Source::of(text.as_bytes()).build_tool, "{text}");
        }
        for text in [
            r#"import "go/token""#,
            r#"import "example.com/make""#,
            r#"t.Log("make sure")"#,
            r#"t.Log("go on")"#,
            "; go build()",
            "// go vet",
        ] {
            assert!(!Source::of(text.as_bytes()).build_tool, "{text}");
        }
    }

    #[test]
    fn finds_a_direct_system_call_and_fears_a_file_it_cannot_read() {
        let of = |text: &str| Source::of(text.as_bytes()).call;
        assert_eq!(of("os.StartProcess(name, nil, nil)"), Some("StartProcess("));
        assert_eq!(of("os.Open(name)"), None);
        let missing = std::iter::once(PathBuf::from("/nowhere/x.go"));
        assert_eq!(Source::read(missing).up, usize::MAX);
    }
}
