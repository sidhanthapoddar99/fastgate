//! The checks that a boundary has none of although nobody wrote so. The gate goes on without them,
//! and it names them, because their code would else look checked.

use super::Kind;
use super::tools;
use crate::config::form::keys::words::Language;
use crate::config::form::lower::custom::rung;
use crate::config::form::lower::lane::Lane;
use crate::config::form::lower::{Model, out};
use crate::config::keys::gate::GateRung;
use crate::select::Rung;
use std::path::PathBuf;

/// A boundary without a lint, a format check or a type check, and why it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absent {
    pub boundary: String,
    /// The rung that such a check stands on.
    pub rung: Rung,
    pub why: Lack,
    /// The file that the boundary stands in, where `false` would say that this is on purpose.
    pub file: Option<PathBuf>,
}

/// What is missing for a check that comes by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lack {
    /// One of these packages, or settings of its tool.
    Tool(Vec<&'static str>),
    /// A check that fastgate knows for this language.
    Language(&'static str),
    /// The project file from which the tool selects its inputs.
    Project(&'static str),
    /// A Cargo package that has the code.
    Package,
}

impl Lack {
    /// What stands in the way where fastgate has no such check for the language. A formatter finds
    /// no fault in the code, so nobody misses one, and JavaScript has no types.
    pub(super) const fn of_language(language: Language, kind: Kind) -> Option<Self> {
        let language = match (language, kind) {
            (_, Kind::Format) | (Language::JavaScript, _) => return None,
            (Language::Go, _) => "Go",
            (Language::C, _) => "C and C++",
            (Language::CSharp, _) => "C#",
            (Language::Rust | Language::Python | Language::TypeScript, _) => return None,
        };
        Some(Self::Language(language))
    }

    pub(super) fn of_tool(language: Language, kind: Kind) -> Self {
        Self::Tool(tools::packages(language, kind))
    }

    /// For Rust code that no package has.
    pub(super) fn of_package(model: &Model<'_>, lane: &Lane<'_>) -> Option<Self> {
        let code = |path: &str| path.ends_with(".rs") && lane.globs.holds(path);
        let mut bases = lane.globs.bases.iter();
        let any = bases.any(|base| model.facts.any_file_of((&base.path, base.depth), &code));
        any.then_some(Self::Package)
    }
}

/// Keeps that `lane` has no check of `kind`, unless a person says so for the whole project or has a
/// command of their own for it.
pub(super) fn keep(model: &mut Model<'_>, lane: &Lane<'_>, kind: Kind, why: Lack) {
    let (rung_of, gate) = match kind {
        Kind::Lint => (Rung::Lint, GateRung::Lint),
        Kind::Format => (Rung::Format, GateRung::Lint),
        Kind::Typecheck => (Rung::Typecheck, GateRung::Typecheck),
    };
    let mut without = model.form.project.value.gate.without.iter();
    let mut own = lane.boundary().custom.values();
    if without.any(|at| at.value == gate) || own.any(|at| rung(at.value.kind.value) == kind.word())
    {
        return;
    }
    model.absent.push(Absent {
        boundary: lane.name.to_owned(),
        rung: rung_of,
        why,
        file: out::place(lane.at).source.file().map(PathBuf::from),
    });
}
