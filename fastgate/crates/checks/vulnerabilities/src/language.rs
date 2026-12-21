//! The languages whose packages are checked, and how each spells a package's name.

use serde::{Deserialize, Serialize};
use std::fmt;

/// One language's packages, which is one list of known vulnerabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    Rust,
    /// Packages from the npm registry, whichever program installs them.
    Npm,
    Python,
    Go,
    Dotnet,
}

impl Language {
    pub const ALL: [Self; 5] = [Self::Rust, Self::Npm, Self::Python, Self::Go, Self::Dotnet];

    /// The name in JSON and in the table.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Npm => "npm",
            Self::Python => "python",
            Self::Go => "go",
            Self::Dotnet => "dotnet",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.id() == id)
    }

    /// What OSV calls the language's packages, in a record and in an address.
    pub(crate) const fn osv(self) -> &'static str {
        match self {
            Self::Rust => "crates.io",
            Self::Npm => "npm",
            Self::Python => "PyPI",
            Self::Go => "Go",
            Self::Dotnet => "NuGet",
        }
    }

    /// The one spelling a registry gives to names it treats as the same.
    pub(crate) fn name(self, name: &str) -> String {
        match self {
            Self::Npm | Self::Go => name.to_owned(),
            Self::Rust => name.replace('_', "-").to_lowercase(),
            Self::Dotnet => name.to_lowercase(),
            Self::Python => {
                let parts = name.split(['-', '_', '.']).filter(|part| !part.is_empty());
                parts.collect::<Vec<_>>().join("-").to_lowercase()
            }
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rust => "Rust",
            Self::Npm => "npm",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Dotnet => ".NET",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_the_spelling_of_its_registry() {
        assert_eq!(Language::Python.name("Foo_.Bar"), "foo-bar");
        assert_eq!(Language::Dotnet.name("Newtonsoft.Json"), "newtonsoft.json");
        assert_eq!(Language::Npm.name("JSONStream"), "JSONStream");
        assert_eq!(Language::Rust.name("serde_json"), "serde-json");
        for language in Language::ALL {
            assert_eq!(Language::named(language.id()), Some(language));
        }
    }
}
