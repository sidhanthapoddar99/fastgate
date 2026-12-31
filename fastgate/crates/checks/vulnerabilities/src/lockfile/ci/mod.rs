//! The files of CI systems, which name steps that others wrote. A new system is a row in [`kind`]
//! and a reader beside GitHub's.

pub(super) mod github;

use super::Format;
use crate::language::Language;

/// The list and the format of the CI file `name` in `folder`.
pub(super) fn kind(folder: &str, name: &str) -> Option<(Language, Format)> {
    let stem = name
        .strip_suffix(".yml")
        .or_else(|| name.strip_suffix(".yaml"));
    let format = match (folder, stem) {
        (".github/workflows", _) if name == "actions.lock" => Format::ActionsLock,
        // GitHub starts only the workflows of this one folder. An action can lie in any.
        (".github/workflows", Some(_)) | (_, Some("action")) => Format::Uses,
        _ => return None,
    };
    Some((Language::GithubActions, format))
}
