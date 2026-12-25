//! The JSON Schema of each kind of config file, so an editor checks the same keys the loader reads.
//! The program carries the committed schemas and not the code that writes them, which is larger. A
//! test makes them from the types again and fails when one is stale.

#[cfg(test)]
mod generated;
#[cfg(test)]
mod samples;

use crate::config::form::keys::words::Language;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// One kind of config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// `fastgate.yaml` of a project.
    Project,
    Language(Language),
    Recipe,
    Resource,
    Boundary,
    Skip,
    /// `fastgate.yaml` in fastgate's home.
    Home,
    /// The one language file that the home takes.
    HomeRust,
}

macro_rules! schema {
    ($name:literal) => {
        include_str!(concat!("../../../../../../schemas/fastgate.", $name, "schema.json"))
    };
}

impl File {
    /// Every kind, with one for each language.
    pub const ALL: [Self; 14] = [
        Self::Project,
        Self::Language(Language::Rust),
        Self::Language(Language::Python),
        Self::Language(Language::TypeScript),
        Self::Language(Language::JavaScript),
        Self::Language(Language::Go),
        Self::Language(Language::C),
        Self::Language(Language::CSharp),
        Self::Recipe,
        Self::Resource,
        Self::Boundary,
        Self::Skip,
        Self::Home,
        Self::HomeRust,
    ];

    /// Where the file lies. A name that its author picks is `<name>`.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Project => ".fastgate/fastgate.yaml",
            Self::Language(language) => match language {
                Language::Rust => ".fastgate/languages/rust.yaml",
                Language::Python => ".fastgate/languages/python.yaml",
                Language::TypeScript => ".fastgate/languages/typescript.yaml",
                Language::JavaScript => ".fastgate/languages/javascript.yaml",
                Language::Go => ".fastgate/languages/go.yaml",
                Language::C => ".fastgate/languages/c.yaml",
                Language::CSharp => ".fastgate/languages/csharp.yaml",
            },
            Self::Recipe => ".fastgate/recipes/<name>.yaml",
            Self::Resource => ".fastgate/resources/<name>.yaml",
            Self::Boundary => ".fastgate/boundaries/<name>.yaml",
            Self::Skip => ".fastgate/skip.yaml",
            Self::Home => "~/.fastgate/fastgate.yaml",
            Self::HomeRust => "~/.fastgate/languages/rust.yaml",
        }
    }

    const fn text(self) -> &'static str {
        match self {
            Self::Project => schema!(""),
            Self::Language(language) => match language {
                Language::Rust => schema!("language-rust."),
                Language::Python => schema!("language-python."),
                Language::TypeScript => schema!("language-typescript."),
                Language::JavaScript => schema!("language-javascript."),
                Language::Go => schema!("language-go."),
                Language::C => schema!("language-c."),
                Language::CSharp => schema!("language-csharp."),
            },
            Self::Recipe => schema!("recipe."),
            Self::Resource => schema!("resource."),
            Self::Boundary => schema!("boundary."),
            Self::Skip => schema!("skip."),
            Self::Home => schema!("home."),
            Self::HomeRust => schema!("home-rust."),
        }
    }
}

/// The schema of one kind of file.
pub fn of(file: File) -> &'static Value {
    static READ: LazyLock<HashMap<&str, Value>> = LazyLock::new(|| {
        let read = |file: File| (file.path(), committed(file.text()));
        File::ALL.into_iter().map(read).collect()
    });
    &READ[file.path()]
}

/// The keys of the project's files in the form of fastgate 0.8, all merged. Only the settings pages
/// read them, until they list the keys of the files in `.fastgate/`.
pub(in crate::config) fn merged() -> Value {
    committed(include_str!("schema/old/merged.schema.json"))
}

/// The keys of the home's file in the form of fastgate 0.8, for the same pages.
pub(in crate::config) fn global() -> Value {
    committed(include_str!("schema/old/global.schema.json"))
}

fn committed(text: &str) -> Value {
    serde_json::from_str(text).expect("the committed schema is JSON")
}
