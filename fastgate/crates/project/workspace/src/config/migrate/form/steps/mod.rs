//! What `fastgate config migrate` does with the new files: it shows them, writes them, and takes
//! the old ones out. The old files stay until the last step, so each step can be done again.

mod compare;
mod facts;
mod files;
mod old_files;
mod packages;
mod secrets;
mod write;

use super::note::Note;
use super::{NewForm, new_form, new_home};
use crate::config::form::SINCE;
use crate::config::load::{Find, LoadOptions, load_given, load_global_instead};
pub use compare::{Compared, Outcome};
use fastgate_base::config_files::{MAIN, PROJECT};
use fastgate_diag::{Diagnostic, Location, Severity, codes};
pub use old_files::{leftovers, old_root};
use std::path::{Path, PathBuf};

/// Why nothing was written or deleted.
fn refused(file: &Path, why: String) -> Diagnostic {
    let fault = Diagnostic::error(&codes::config::NOT_MIGRATED, why);
    fault.at(Location::file(file.to_owned()))
}

/// What is wanted of the new files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Says what the new files are, and writes nothing.
    Show,
    Write,
    /// Deletes the old files.
    RemoveOld,
}

impl Step {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Write => "write",
            Self::RemoveOld => "remove-old",
        }
    }
}

/// What stands where a new file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    New,
    /// The same text already, from an earlier call.
    There,
    /// An old file with the same name, whose text Git keeps.
    Replaces,
}

impl State {
    pub const fn word(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::There => "there",
            Self::Replaces => "replaces-old",
        }
    }
}

/// One file of the new form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile {
    /// From the main folder.
    pub path: PathBuf,
    pub text: String,
    pub state: State,
}

impl NewFile {
    /// The text for a screen or a log: the value of a name that looks like a secret is left out.
    pub fn shown(&self) -> String {
        secrets::hidden(&self.text)
    }
}

/// What a step found and did.
#[derive(Debug, Clone, Default)]
pub struct Moved {
    /// The project's main folder, or the home.
    pub root: PathBuf,
    pub files: Vec<NewFile>,
    pub written: bool,
    /// The old files that are still there, from the main folder.
    pub old: Vec<PathBuf>,
    /// The old files that this step deleted.
    pub removed: Vec<PathBuf>,
    /// What could not be carried over as it was.
    pub notes: Vec<Note>,
    /// Each old and new check beside the other. Empty for the home, and while the new files do not
    /// load.
    pub checks: Vec<Compared>,
    /// Why the new files do not load yet.
    pub faults: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
}

/// Does `step` for the project whose old config lies in `root`.
pub fn project(root: &Path, step: Step) -> Result<Moved, Vec<Diagnostic>> {
    let form = new_form(root, SINCE)?;
    let mut moved = Moved {
        root: root.to_owned(),
        old: form
            .old
            .iter()
            .filter(|file| root.join(file).exists())
            .cloned()
            .collect(),
        ..Moved::default()
    };
    if step == Step::RemoveOld {
        return remove_old(moved, &form);
    }
    let files = write::states(root, &form)?;
    moved.look(&form, &files);
    let kept = compare::refuse_lost(&moved.checks);
    if step == Step::Write {
        kept?;
        moved.warnings = write::write(root, &files)?;
        moved.written = true;
        // The files count now as they lie on the disk.
        moved.look(&form, &[]);
    } else if let Err(lost) = kept {
        // The files still show, so a person sees where the check should be.
        moved.faults.extend(lost);
    }
    moved.files = files;
    moved.notes = form.notes;
    Ok(moved)
}

impl Moved {
    /// Loads the new config, with `files` in place of what the disk holds, and compares both sides.
    fn look(&mut self, form: &NewForm, files: &[NewFile]) {
        let given = files.iter().filter(|file| file.state != State::There);
        let given = given
            .map(|file| (self.root.join(&file.path), file.text.clone()))
            .collect();
        let options = LoadOptions::files_only(Find::File(self.root.join(PROJECT)));
        match load_given(&options, given) {
            Ok(new) => {
                self.faults.clear();
                self.checks = compare::compare(form, &new);
            }
            Err(faults) => self.faults = faults,
        }
    }
}

/// Deletes the old files. The new ones count as they are now, with what a person changed in them.
fn remove_old(mut moved: Moved, form: &NewForm) -> Result<Moved, Vec<Diagnostic>> {
    moved.look(form, &[]);
    if !moved.faults.is_empty() {
        let why = "the old files stay, because the new ones do not load yet";
        let mut faults = vec![Diagnostic::error(&codes::config::NOT_MIGRATED, why)];
        faults.append(&mut moved.faults);
        return Err(faults);
    }
    // A person may have taken a check out since, so this only says it.
    moved.warnings = compare::refuse_lost(&moved.checks)
        .err()
        .unwrap_or_default();
    for warning in &mut moved.warnings {
        warning.severity = Severity::Warning;
    }
    moved.removed = old_files::remove(&moved.root, form)?;
    let gone = std::mem::take(&mut moved.old);
    moved.old = gone
        .into_iter()
        .filter(|file| moved.root.join(file).exists())
        .collect();
    Ok(moved)
}

/// Does `step` for the settings of this computer in `home`. The old file stays under another name,
/// because an older fastgate on the computer may need it back.
pub fn home(home: &Path, step: Step) -> Result<Moved, Vec<Diagnostic>> {
    let form = new_home(home)?;
    let files = write::states(home, &form)?;
    let text = |file: &&NewFile| file.path == Path::new(MAIN);
    let main = files
        .iter()
        .find(text)
        .map_or("", |file| file.text.as_str());
    let mut moved = Moved {
        root: home.to_owned(),
        old: form.old.clone(),
        faults: load_global_instead(home, main).err().unwrap_or_default(),
        notes: form.notes,
        ..Moved::default()
    };
    if step == Step::Write {
        moved.warnings = write::write(home, &files)?;
        old_files::set_aside(home)?;
        moved.written = true;
        moved.old.clear();
    }
    moved.files = files;
    Ok(moved)
}
