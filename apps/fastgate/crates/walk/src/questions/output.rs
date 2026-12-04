//! Binds the directory in which a run made or removed one of its own names.

use super::{Walker, cargo, changes, check_names};
use crate::Refusal;
use crate::live::Ending;
use fastgate_answer::{Kind, LastLink, shared_temp_path};
use fastgate_observe::{Kernel, Question};
use fastgate_tree::Ask;

impl Walker<'_, '_> {
    /// Asks about the folder a call made a name in, which had to be a folder for the make to
    /// succeed. An `O_TMPFILE` open names that folder itself.
    pub(super) fn folder_of(&mut self, question: &Question) -> Result<(), Refusal> {
        check_names(&changes::names(question))?;
        let spelled = changes::spelled(question);
        let parent = if question.flag("O_TMPFILE") {
            Some(spelled.as_path())
        } else {
            spelled.parent()
        };
        let parent = parent.ok_or_else(|| Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: spelled.clone(),
        })?;
        let trail = self.live.resolve(parent, LastLink::Follow)?;
        let folder = trail.end.path();
        check_parent(question, &trail.end)?;
        self.steps_for(
            &trail,
            cargo::directory_metadata(question, &trail, self.generated),
        )?;
        if question.kernel.is_none() {
            self.unproved();
        }
        let roots = self.collect.roots();
        let lease_ancestor = self.is_lease_ancestor(folder);
        let anchor = self.collect.is_directory_anchor(folder);
        if !anchor && (self.changes.own(folder, question.order, true) || roots.in_artifacts(folder))
        {
            return Ok(());
        }
        if lease_ancestor || anchor || !roots.above_checkout(folder) {
            let (label, _) = self.end(&trail)?;
            let ask = if lease_ancestor || anchor || shared_temp_path(folder) {
                // A new direct entry depends on the directory's namespace.
                Ask::ENTER | Ask::EXISTS
            } else {
                Ask::ENTER
            };
            self.collect.ask(&label, ask)?;
        }
        Ok(())
    }
}

fn check_parent(question: &Question, end: &Ending) -> Result<(), Refusal> {
    let path = end.path();
    if !matches!(end, Ending::Found { stamp, .. } if stamp.kind() == Kind::Directory) {
        return Err(Refusal::Mismatch {
            order: question.order,
            call: question.call,
            path: path.to_owned(),
            logged: "a name made in it".to_owned(),
            walked: "a lookup that did not end in a directory".to_owned(),
        });
    }
    if let Some(Kernel::Path(kernel) | Kernel::Deleted(kernel)) = &question.kernel
        && changes::normal(kernel).parent() != Some(path)
    {
        return Err(Refusal::KernelName {
            order: question.order,
            call: question.call,
            path: path.to_owned(),
            kernel: kernel.display().to_string(),
        });
    }
    Ok(())
}
