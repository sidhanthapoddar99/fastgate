//! Writes the new files. Nothing that a person made is written over.

use super::super::NewForm;
use super::super::paths::IGNORE;
use super::old_files::committed;
use super::{NewFile, State, refused};
use crate::config::migrate::project::{existing, folder_for};
use crate::config::migrate::{atomic_write, not_durable};
use fastgate_base::config_files::{MAIN, PROJECT};
use fastgate_base::fs::atomic::Written;
use fastgate_diag::Diagnostic;
use std::path::Path;

/// Each new file with what stands in its place now. A file that is no old one and holds something
/// else is a person's, and an old one goes only when Git keeps its text.
pub(super) fn states(root: &Path, form: &NewForm) -> Result<Vec<NewFile>, Vec<Diagnostic>> {
    let mut files = Vec::new();
    let mut faults = Vec::new();
    let mut open = Vec::new();
    for (path, text) in &form.files {
        let state = match existing(&root.join(path))? {
            None => State::New,
            Some(there) if there == *text => State::There,
            // The list keeps its own lines, and new ones come behind them.
            Some(there) if path == Path::new(IGNORE) && text.starts_with(&there) => State::Replaces,
            Some(_) if form.replaced.contains(path) => {
                open.push(path.clone());
                State::Replaces
            }
            Some(_) => {
                let why = format!(
                    "nothing was written: {} is there already and holds something else. {}move it \
                     away, or delete it when an earlier `fastgate config migrate --write` made it",
                    path.display(),
                    go_on(root)
                );
                let fault = refused(path, why);
                // This command would only say the same again.
                faults.push(match root.join(PROJECT).is_file() {
                    true => fault.next("fastgate check"),
                    false => fault,
                });
                State::There
            }
        };
        files.push(NewFile {
            path: path.clone(),
            text: text.clone(),
            state,
        });
    }
    for path in committed(root, &open).err().into_iter().flatten() {
        let why = format!(
            "nothing was written: {} gets a new text, and Git does not hold the one it has. \
             Commit it first",
            path.display()
        );
        faults.push(refused(&path, why));
    }
    match faults.is_empty() {
        true => Ok(files),
        false => Err(faults),
    }
}

/// What a person does who has moved already and changed the new files since.
fn go_on(root: &Path) -> &'static str {
    if root.join(PROJECT).is_file() {
        "If your new files are right, `fastgate config migrate --remove-old` deletes the old ones. \
         If not, "
    } else if root.join(MAIN).is_file() {
        "If it is right, delete the old file. If not, "
    } else {
        "To go on, "
    }
}

/// Writes every file that is not there yet. The main file comes last, because it is what makes the
/// new form count, and just before it the ones that take an old file's place.
pub(super) fn write(root: &Path, files: &[NewFile]) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    let mut wanted: Vec<&NewFile> = files
        .iter()
        .filter(|file| file.state != State::There)
        .collect();
    wanted.sort_by_key(|file| {
        let main = file.path == Path::new(PROJECT);
        (main, file.state == State::Replaces, &file.path)
    });
    let mut warnings = Vec::new();
    for file in wanted {
        let path = root.join(&file.path);
        folder_for(&path)?;
        if let Written::DurabilityUnknown(why) = atomic_write(&path, file.text.as_bytes())? {
            warnings.push(not_durable(&path, &why));
        }
        startable(root, &file.path);
    }
    Ok(warnings)
}

/// A script that could be started by its name still can be, in its new folder.
fn startable(root: &Path, path: &Path) {
    let old = crate::config::keys::resource::SCRIPTS;
    let Some(name) = path.strip_prefix(".fastgate/scripts").ok() else {
        return;
    };
    if let Ok(held) = std::fs::metadata(root.join(old).join(name)) {
        // Without the right to start it, the call says so itself.
        let _ = std::fs::set_permissions(root.join(path), held.permissions());
    }
}
