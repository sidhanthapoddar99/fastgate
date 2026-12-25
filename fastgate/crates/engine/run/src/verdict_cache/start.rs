//! Where a target itself starts: at the look that keys it, or at a later one, when the commands of
//! its services moved a name in a folder after that look.

use super::snapshot::Snapshot;
use super::{Pending, Run};

impl Pending {
    /// The look where the target starts. What it reads from there on moves only when the target or
    /// a stranger writes it.
    pub(super) fn start(&self) -> &Snapshot {
        self.later.as_deref().unwrap_or(&self.before)
    }
}

impl Run<'_> {
    /// Looks at `target` again when the commands of its services moved a name in a folder. They run
    /// right before it starts.
    pub(crate) fn resources_ready(&mut self, target: &str) {
        if self.names_moved(target) {
            self.look_again(target);
        }
    }

    /// Whether a name came or went in a folder of the checkout since the last look at `target`,
    /// where a watch can tell what its tests read.
    fn names_moved(&self, target: &str) -> bool {
        let Some(pending) = self.pending.get(target) else {
            return false;
        };
        let last = pending.start();
        let whole = last.inputs().whole();
        fastgate_reuse::observe::AVAILABLE && !self.audit && whole.names_moved_since(last.looked)
    }

    /// Looks at `target` where it starts, and plans its watch again: the key leaves out an ignored
    /// file that a command before it made new, as it does one that was there before, so only the
    /// watch can learn that a test read it.
    ///
    /// Another program may write between this look and the start of the watch. In a folder that the
    /// plan has, the watch sees the test read what was written, and the pass holds those bytes. An
    /// entry that comes new after this look is in no plan, as one that comes while the test runs.
    fn look_again(&mut self, target: &str) {
        let Some(pending) = self.pending.get(target) else {
            return;
        };
        let asked = [(target.to_owned(), pending.launched.clone())];
        let jobs = self.prepare_jobs(&asked);
        let listing = self.moment(&asked, false);
        let found = listing.and_then(|listing| self.take(&jobs, &listing).remove(0));
        let Some(mut pending) = self.pending.remove(target) else {
            return;
        };
        match found {
            Ok(found) => {
                pending.later = Some(Box::new(found));
                self.plan_watch(target, &mut pending);
                self.pending.insert(target.to_owned(), pending);
            }
            Err(why) => self.refuse(target, why.0),
        }
    }
}
