//! The lists of known vulnerabilities, one for each language's packages and one for the steps of a CI
//! system, and how each spells a name.

use serde::{Deserialize, Serialize};
use std::fmt;

/// One list of known vulnerabilities: a language's packages, or the steps of a CI system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    Rust,
    /// Packages from the npm registry, whichever program installs them.
    Npm,
    Python,
    Go,
    Dotnet,
    /// Steps that a workflow takes from another repository, by the repository's name and a tag.
    GithubActions,
}

impl Language {
    pub const ALL: [Self; 6] = [
        Self::Rust,
        Self::Npm,
        Self::Python,
        Self::Go,
        Self::Dotnet,
        Self::GithubActions,
    ];

    /// The name in JSON and in the table.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Npm => "npm",
            Self::Python => "python",
            Self::Go => "go",
            Self::Dotnet => "dotnet",
            Self::GithubActions => "github-actions",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.id() == id)
    }

    /// Whether it is about the steps of a CI system and not about packages.
    pub const fn is_ci(self) -> bool {
        matches!(self, Self::GithubActions)
    }

    /// Whether a tool picks each version from a range, so an update can end a finding without an
    /// edit. A step runs with the version that its file names.
    pub(crate) const fn has_ranges(self) -> bool {
        !self.is_ci()
    }

    /// What OSV calls the language's packages, in a record and in an address.
    pub(crate) const fn osv(self) -> &'static str {
        match self {
            Self::Rust => "crates.io",
            Self::Npm => "npm",
            Self::Python => "PyPI",
            Self::Go => "Go",
            Self::Dotnet => "NuGet",
            Self::GithubActions => "GitHub Actions",
        }
    }

    /// The one spelling a registry gives to names it treats as the same.
    pub(crate) fn name(self, name: &str) -> String {
        match self {
            Self::Npm | Self::Go => name.to_owned(),
            Self::Rust => name.replace('_', "-").to_lowercase(),
            Self::Dotnet => name.to_lowercase(),
            Self::GithubActions => {
                let name = name.to_lowercase();
                let own = name.strip_prefix("https://github.com/");
                own.unwrap_or(&name).to_owned()
            }
            Self::Python => {
                let parts = name.split(['-', '_', '.']).filter(|part| !part.is_empty());
                parts.collect::<Vec<_>>().join("-").to_lowercase()
            }
        }
    }

    /// The names under which a list may know `name`. A step that lies in a folder of a repository
    /// has the repository's version, and most records name the repository alone.
    pub(crate) fn names(self, name: &str) -> Vec<String> {
        let name = self.name(name);
        let folder = name.match_indices('/').nth(1).map(|(at, _)| at);
        let whole = folder.filter(|_| self == Self::GithubActions);
        let repository = whole.map(|at| name[..at].to_owned());
        std::iter::once(name).chain(repository).collect()
    }

    /// `fixed` as somebody writes it in the place of `version`. A list leaves out the `v` that
    /// most tags start with.
    pub(crate) fn spelled(self, fixed: String, version: &str) -> String {
        let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
        match self {
            Self::GithubActions if digit(&fixed) && !digit(version) => format!("v{fixed}"),
            _ => fixed,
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
            Self::GithubActions => "GitHub Actions",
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
        let actions = Language::GithubActions;
        assert_eq!(actions.names("Some/Tool"), ["some/tool"]);
        let folder = ["some/tool/sub/dir", "some/tool"];
        assert_eq!(actions.names("https://github.com/some/Tool/sub/dir"), folder);
        assert_eq!(Language::Go.names("a.b/c/d"), ["a.b/c/d"]);
        for language in Language::ALL {
            assert_eq!(Language::named(language.id()), Some(language));
        }
    }

    #[test]
    fn a_fix_is_spelled_like_the_tag_it_replaces() {
        let spelled = |fixed: &str, version: &str, language: Language| {
            language.spelled(fixed.to_owned(), version)
        };
        let actions = Language::GithubActions;
        assert_eq!(spelled("46.0.1", "v45.0.7", actions), "v46.0.1");
        assert_eq!(spelled("46.0.1", "main", actions), "v46.0.1");
        assert_eq!(spelled("1.13.0", "1.12.1", actions), "1.13.0");
        assert_eq!(spelled("1.2.3", "v1.2.0", Language::Go), "1.2.3");
    }
}
