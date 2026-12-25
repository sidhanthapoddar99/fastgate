//! Select the machine settings from the direct files, environment and flags before loading them.

use super::layers::Found;
use super::{Layer, LayerKind, path};
use crate::config::de::{Sink, read};
use crate::config::keys::options::CONFIG_DIR;
use crate::config::tree::source::Source;
use fastgate_base::config_files::OLD_MAIN;
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// The directory in use for the machine settings and how it was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineFolder {
    pub path: PathBuf,
    pub source: Source,
}

pub(super) fn choose<'a>(
    root: &Path,
    default: Option<&Path>,
    user_home: Option<&Path>,
    candidates: impl IntoIterator<Item = &'a Layer>,
    found: &mut Found,
) -> Option<MachineFolder> {
    let mut choice = None;
    let mut file_settings = Vec::new();
    for layer in candidates {
        let Some(node) = layer.tree.at(&[CONFIG_DIR.key]) else {
            continue;
        };
        if matches!(layer.kind, LayerKind::Project | LayerKind::Local) {
            file_settings.push(&node.source);
        }
        let sink = Sink::default();
        let value = read::<String>(node, CONFIG_DIR.key, &sink);
        found.faults.extend(sink.into_diagnostics());
        if let Some(text) = value {
            match path::expand(root, user_home, &text) {
                Ok(path) => {
                    choice.get_or_insert_with(|| MachineFolder {
                        path,
                        source: node.source.clone(),
                    });
                }
                Err(why) => found.faults.push(problem(&node.source, why.to_owned())),
            }
        }
    }
    let choice = choice.or_else(|| {
        Some(MachineFolder {
            path: default?.to_path_buf(),
            source: Source::Default,
        })
    })?;
    let choice = verify_choice(choice, found)?;
    warn_file_settings(file_settings, &choice.path, &mut found.warnings);
    Some(choice)
}

fn warn_file_settings(sources: Vec<&Source>, dir: &Path, warnings: &mut Vec<Diagnostic>) {
    warnings.extend(sources.into_iter().map(|source| {
        let warning = Diagnostic::warning(
            &codes::config::FILE_CONFIG_DIR,
            format!("using {} for the machine settings", dir.display()),
        );
        source.place(warning, CONFIG_DIR.key)
    }));
}

fn verify_choice(mut choice: MachineFolder, found: &mut Found) -> Option<MachineFolder> {
    if choice.source == Source::Default {
        return Some(choice);
    }
    let file = super::form::home_file(&choice.path);
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            found.faults.push(problem(
                &choice.source,
                format!("{} is not a regular file", file.display()),
            ));
            return None;
        }
        // Whoever reads the folder says how the settings of an older fastgate move.
        Err(_) if choice.path.join(OLD_MAIN).is_file() => {}
        Err(error) => {
            found.faults.push(choice.source.place(
                Diagnostic::io(&codes::config::BAD_CONFIG_DIR, &file, "read", &error),
                CONFIG_DIR.key,
            ));
            return None;
        }
    }
    if let Ok(path) = fastgate_base::path::canonical(&choice.path) {
        choice.path = path;
    }
    Some(choice)
}

fn problem(source: &Source, reason: String) -> Diagnostic {
    source.place(
        Diagnostic::error(&codes::config::BAD_CONFIG_DIR, reason),
        CONFIG_DIR.key,
    )
}
