//! Which programs an entry of the reads table is about. Each language names its programs its own
//! way: Rust as Cargo's flags do (`"api"`, `"api --test fixtures"`), Go by import path, CMake by the
//! executable's target, .NET by project and Python and web suites by target name. `"*"` is every program.

use super::Language;
use std::fmt;

/// The programs one entry speaks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// Every program of the language.
    Every,
    /// Every program of a package: a Rust package, a Go package, a CMake executable or a .NET
    /// project, which are one program each but in Rust.
    Package(String),
    /// One program of a Rust package: its kind and, but for `lib`, its target's name, as in
    /// `test/fixtures`.
    Program { package: String, program: String },
}

/// Cargo's flags for one kind of target, and the kind's name in a program's.
const KINDS: [(&str, &str); 4] = [
    ("--test", "test"),
    ("--bin", "bin"),
    ("--bench", "bench"),
    ("--example", "example"),
];

impl Selector {
    pub(super) fn parse(language: Language, text: &str) -> Result<Self, String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        if words == ["*"] {
            return Ok(Self::Every);
        }
        let named = |name: &str| {
            !name.starts_with('-') && !name.is_empty() && name.chars().all(|c| !c.is_whitespace())
        };
        let found = match (language, &words[..]) {
            (_, [one]) if named(one) => Some(Self::Package((*one).to_owned())),
            (Language::Rust, [package, "--lib"]) if named(package) => Some(Self::Program {
                package: (*package).to_owned(),
                program: "lib".into(),
            }),
            (Language::Rust, [package, flag, name]) if named(package) && named(name) => KINDS
                .iter()
                .find(|(it, _)| it == flag)
                .map(|(_, kind)| Self::Program {
                    package: (*package).to_owned(),
                    program: format!("{kind}/{name}"),
                }),
            _ => None,
        };
        found.ok_or_else(|| match language {
            Language::Rust => format!(
                "`{text}` names no program; write \"*\", a package as \"api\", or one of its \
                 programs as \"api --lib\", \"api --test fixtures\", \"api --bin tool\", \
                 \"api --bench speed\" or \"api --example demo\""
            ),
            _ => format!(
                "`{text}` names no program; write \"*\" or one {} name",
                match language {
                    Language::Python | Language::Web => "test target",
                    Language::Go => "package import path",
                    Language::Cmake => "executable target",
                    _ => "test project",
                }
            ),
        })
    }

    /// Whether the entry speaks for the program `program` of `package`, with `program` as
    /// [`Selector::Program`] spells it.
    pub fn selects(&self, package: &str, program: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Package(name) => name == package,
            Self::Program {
                package: name,
                program: kind,
            } => name == package && kind == program,
        }
    }

    /// The package the entry names, `None` for every program.
    pub fn package(&self) -> Option<&str> {
        match self {
            Self::Every => None,
            Self::Package(package) | Self::Program { package, .. } => Some(package),
        }
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Every => out.write_str("*"),
            Self::Package(package) => out.write_str(package),
            Self::Program { package, program } => match program.split_once('/') {
                Some((kind, name)) => write!(out, "{package} --{kind} {name}"),
                None => write!(out, "{package} --{program}"),
            },
        }
    }
}
