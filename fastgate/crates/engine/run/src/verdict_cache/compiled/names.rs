//! Which of the files that a build read go on the project's list, because an edit to one can change
//! the target although nothing else leads from it.

use super::Stamps;
use std::path::Path;

impl Stamps<'_> {
    /// Names `path`, which the build asked for as `asked`, unless the key holds it and Cargo's graph
    /// leads from it: a package has it, and no other package named it. The key can hold more than
    /// the config leads from, such as a file that a documentation test includes, and for a check
    /// each file of its language.
    pub(super) fn name(&mut self, asked: &Path, path: &Path) {
        let mut above = path.ancestors().skip(1);
        if !self.inputs.lists(path) || self.borrowed.contains(asked) {
            self.named.insert(path.to_path_buf());
        } else if !self.packages.is_empty() && !above.any(|dir| self.packages.contains(dir)) {
            self.strays.insert(path.to_path_buf());
        }
    }
}
