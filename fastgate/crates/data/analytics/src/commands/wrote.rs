//! What one command wrote and what its reused passes did not, as [`Written`] adds it up.

use super::Command;
use fastgate_base::written::Written;

impl Command {
    /// The bytes of its checks. One that never started wrote nothing and is not counted.
    pub fn written(&self) -> Written {
        let mut all = Written::default();
        for target in self.targets.iter().filter(|t| !t.wall.is_zero()) {
            let ssd = target.writes.as_ref().ok().map(|(bytes, _)| *bytes);
            all.add_run(ssd, target.ram_bytes);
        }
        for pass in &self.reused {
            all.add_reused(pass.saved_bytes);
        }
        all
    }
}
