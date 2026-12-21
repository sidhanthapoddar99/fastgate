//! Converts a project from the layout of fastgate 0.3.2 and older: boundaries, targets and the
//! ignore list in `fastgate.toml` or its includes, boundary lists in
//! `.fastgate/boundaries/<name>/settings`, and more targets in `.fastgate/targets/`. Each boundary
//! gets a file of its own with the targets that test it, and the ignore list becomes
//! `.fastignore`.
//!
//! The converter works on texts and writes nothing. It proves that the new files set what the old
//! ones did and hold every comment, and refuses the project otherwise.

mod general;
mod moving;
mod paths;
mod settings;
mod text;
mod verify;

pub(super) use general::{older_than_read, raise_min_version};
pub(super) use paths::{OnDisk, lines};
pub(super) use text::{comments as comments_of, head as file_head};

use crate::config::load::{FASTIGNORE, boundary_file};
use moving::Moving;
use std::path::{Path, PathBuf};
use toml_edit::DocumentMut;

/// What fastgate 0.3.2 wrote into a new project's `.fastgate/targets/`. It sets nothing and shows
/// the old layout, so it goes.
const OLD_EXAMPLE: &str = include_str!("old-example.txt");

/// Which of the old files one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Main,
    Include,
    /// A file of `.fastgate/targets/`.
    Targets,
    /// A boundary's settings file.
    Settings,
}

/// One old file: its path from the project root, or whole when it lies outside.
#[derive(Debug, Clone)]
pub(super) struct Old {
    pub path: PathBuf,
    pub role: Role,
    pub text: String,
}

/// A file as the conversion leaves it; `None` for one that goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct New {
    pub path: PathBuf,
    pub text: Option<String>,
}

/// What the converter asks about the project around the files.
pub(super) struct Project<'a> {
    /// What a path from the project root names.
    pub on_disk: &'a dyn Fn(&str) -> OnDisk,
    /// The version that a project's `min-version` becomes, when it has one that is older.
    pub version: Option<&'a str>,
}

/// The files that change, new ones included; none when the project has nothing of the old layout.
/// `files` are in the order fastgate 0.3.2 merged them, the project file first.
pub(super) fn convert(files: &[Old], project: &Project<'_>) -> Result<Vec<New>, String> {
    let mut moving = Moving::default();
    let mut docs = Vec::new();
    for file in files {
        let shown = file.path.display();
        match file.role {
            Role::Settings => moving.settings(file)?,
            _ if file.role == Role::Targets && file.text == OLD_EXAMPLE => {
                docs.push((file, None));
            }
            role => {
                let doc = file.text.parse::<DocumentMut>();
                let mut doc = doc.map_err(|why| format!("{shown}: {}", why.message()))?;
                moving.take(&mut doc, file, role)?;
                docs.push((file, Some(doc)));
            }
        }
    }
    let old_folder = |file: &Old| matches!(file.role, Role::Targets | Role::Settings);
    if moving.is_empty() && !files.iter().any(old_folder) {
        return Ok(Vec::new());
    }
    let gone = general::settle(&mut docs, &mut moving, project)?;
    let mut out = written(&docs, &gone, &moving);
    let settings = files.iter().filter(|file| file.role == Role::Settings);
    out.extend(settings.map(|file| New {
        path: file.path.clone(),
        text: None,
    }));
    let boundaries = moving.boundaries(project)?;
    for (name, text) in boundaries {
        out.push(New {
            path: boundary_file::path_of(&name),
            text: Some(text),
        });
    }
    if let Some(text) = moving.fastignore() {
        out.push(New {
            path: FASTIGNORE.into(),
            text: Some(text),
        });
    }
    verify::same(files, &out, project)?;
    Ok(out)
}

/// The old TOML files with what stays in them. One that stays as it was is left out.
fn written(docs: &[(&Old, Option<DocumentMut>)], gone: &[&Path], moving: &Moving) -> Vec<New> {
    let mut out = Vec::new();
    for (file, doc) in docs {
        let path = file.path.clone();
        let Some(doc) = doc
            .as_ref()
            .filter(|_| !gone.contains(&file.path.as_path()))
        else {
            out.push(New { path, text: None });
            continue;
        };
        let mut text = doc.to_string();
        let head = text::head(&file.text);
        if moving.took_head(&file.path) && !head.trim().is_empty() {
            text = format!("{head}{}", text.trim_start_matches('\n'));
        }
        if file.role == Role::Main && !moving.orphans.is_empty() {
            let blocks = moving.orphans.iter().map(|block| block.trim());
            let blocks: Vec<&str> = blocks.collect();
            text = format!("{}\n\n{}\n", text.trim_end(), blocks.join("\n\n"));
        }
        let text = text.trim_start_matches('\n').to_owned();
        if text != file.text {
            out.push(New {
                path,
                text: Some(text),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests;
