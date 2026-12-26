//! Which options of a group belong to which language.

use crate::config::de::Sourced;
use crate::config::form::keys::boundary::Group;
use crate::config::form::keys::words::{Language, Text};
use crate::config::form::lower::Model;
use crate::config::form::lower::out::{Place, place};

const SCRIPTS: &[Language] = &[Language::Python, Language::TypeScript, Language::JavaScript];
const WEB: &[Language] = &[Language::TypeScript, Language::JavaScript];
const RUST: &[Language] = &[Language::Rust];

/// A fault for each option that the language does not have.
pub(crate) fn check(model: &mut Model<'_>, group: &Sourced<Group>, language: Language) {
    let own = &group.value;
    let list = |items: &[Text]| items.first().map(place);
    let rows: [(&str, Option<Place>, &[Language], &str); 13] = [
        (
            "packages",
            list(&own.packages),
            &[Language::Rust, Language::Go],
            "use `files`",
        ),
        ("files", list(&own.files), SCRIPTS, "use `packages`"),
        ("features", list(&own.features), RUST, ""),
        ("programs", list(&own.programs), RUST, ""),
        ("ignored", own.ignored.as_ref().map(place), RUST, ""),
        ("target-dir", own.target_dir.as_ref().map(place), RUST, ""),
        (
            "data-readers",
            own.data_readers.as_ref().map(place),
            &[Language::Rust, Language::C],
            "",
        ),
        ("tool", own.tool.as_ref().map(place), SCRIPTS, ""),
        ("runtime", own.runtime.as_ref().map(place), WEB, ""),
        ("bunfig", own.bunfig.as_ref().map(place), WEB, ""),
        ("isolate", own.isolate.as_ref().map(place), WEB, ""),
        (
            "split",
            own.split.as_ref().map(place),
            &[Language::Python],
            "",
        ),
        (
            "project",
            own.project.as_ref().map(place),
            &[Language::CSharp],
            "",
        ),
    ];
    for (option, at, languages, instead) in rows {
        let Some(at) = at.filter(|_| !languages.contains(&language)) else {
            continue;
        };
        let names: Vec<_> = languages.iter().map(|language| language.word()).collect();
        let names = names.join(", ");
        let better = matches!(
            (option, language),
            (
                "packages",
                Language::Python | Language::TypeScript | Language::JavaScript
            ) | ("files", Language::Rust | Language::Go)
        );
        let instead = match better {
            true => format!("; {instead}"),
            false => String::new(),
        };
        let word = language.word();
        model.fault(
            &at,
            format!("`{option}` is for {names}, not for {word}{instead}"),
        );
    }
}
