//! Whether fastgate now adds a check by itself. The old config had to name each one, so one that
//! it left out stays off.

use crate::config::form::keys::words::Language;
use crate::config::migrate::form::old::Old;
use crate::config::migrate::form::plan::Plan;
use crate::config::migrate::form::plan::role::CheckKind;

/// Whether a unit of `unit` also checks code of `language`: the TypeScript tools read JavaScript.
pub(super) fn speaks(language: Language, unit: Language) -> bool {
    language == unit || (language == Language::JavaScript && unit == Language::TypeScript)
}

/// Whether the check would run although no old unit asked for it.
pub(super) fn comes(old: &Old, plan: &Plan<'_>, language: Language, kind: CheckKind) -> bool {
    if language == Language::Rust {
        return true;
    }
    let tool = |unit: &&super::Unit<'_>| speaks(language, unit.language) && unit.kind == kind;
    if plan.units.iter().any(|unit| tool(&unit)) {
        return true;
    }
    // Ruff formats as well as it lints, so a project that lints with it has the formatter.
    let linted = |unit: &super::Unit<'_>| speaks(language, unit.language);
    let ruff = language == Language::Python && kind == CheckKind::Format;
    (ruff && plan.units.iter().any(linted)) || settings(old, language, kind)
}

/// Whether the project holds settings of the check's tool.
fn settings(old: &Old, language: Language, kind: CheckKind) -> bool {
    let (files, words): (&[&str], &[&str]) = match (language, kind) {
        (Language::Python, CheckKind::Lint | CheckKind::Format) => (
            &["ruff.toml", ".ruff.toml"],
            &["[tool.ruff", "\"ruff", "ruff="],
        ),
        (Language::Python, CheckKind::Typecheck) => (
            &["mypy.ini", ".mypy.ini", "ty.toml"],
            &["[tool.mypy", "[tool.ty", "\"mypy", "\"ty"],
        ),
        (_, CheckKind::Lint) => (&[".oxlintrc.json", "oxlint.config.ts"], &["\"oxlint\""]),
        (_, CheckKind::Format) => (&[".oxfmtrc.json", ".oxfmtrc.jsonc"], &["\"oxfmt\""]),
        (_, CheckKind::Typecheck) => (&["tsconfig.json"], &["\"typescript\""]),
    };
    let packages = match language {
        Language::Python => "pyproject.toml",
        _ => "package.json",
    };
    old.paths.iter().any(|path| {
        let name = path.rsplit('/').next().unwrap_or(path);
        files.contains(&name) || (name == packages && holds(old, path, words))
    })
}

fn holds(old: &Old, path: &str, words: &[&str]) -> bool {
    let text = std::fs::read_to_string(old.root.join(path)).unwrap_or_default();
    words.iter().any(|word| text.contains(word))
}
