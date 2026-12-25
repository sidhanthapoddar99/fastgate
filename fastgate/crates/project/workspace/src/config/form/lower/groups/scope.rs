//! Which files a group can run: its boundary's own, and those of the boundaries that this one
//! `uses` when the group names them. A pass counts exactly these, so a test of another boundary
//! would keep its old pass after an edit.

use super::At;
use crate::config::form::facts::{Base, Globs};
use crate::config::form::folders;
use crate::config::form::keys::boundary::Group;
use crate::config::form::lower::Model;
use crate::config::form::lower::lane::Lane;
use crate::init::tree::within;
use std::collections::BTreeSet;

pub(super) struct Scope<'a> {
    own: &'a Globs,
    used: Vec<Globs>,
}

impl<'a> Scope<'a> {
    pub(super) fn of(model: &Model<'_>, lane: &'a Lane<'a>, group: &Group) -> Self {
        let mut names = BTreeSet::new();
        let mut open: Vec<&str> = Vec::new();
        if !group.files.is_empty() {
            open.extend(lane.boundary().uses.iter().map(|name| name.value.as_str()));
        }
        let mut used = Vec::new();
        while let Some(name) = open.pop() {
            if !names.insert(name) {
                continue;
            }
            if let Some(boundary) = model.form.boundaries.get(name) {
                let boundary = &boundary.value;
                used.push(Globs::new(
                    boundary.paths.iter().map(|glob| glob.value.as_str()),
                ));
                open.extend(boundary.uses.iter().map(|name| name.value.as_str()));
            }
        }
        Self {
            own: &lane.globs,
            used,
        }
    }

    pub(super) fn holds(&self, path: &str) -> bool {
        self.own.holds(path) || self.used.iter().any(|used| used.holds(path))
    }

    /// Whether some file that `glob` names can be in here.
    fn meets(&self, model: &Model<'_>, glob: &str, base: &Base) -> bool {
        if model.facts.is_file(glob) {
            return self.holds(glob);
        }
        let mut bases = [self.own]
            .into_iter()
            .chain(&self.used)
            .flat_map(|globs| &globs.bases);
        bases.any(|own| reaches(own, &base.path) || reaches(base, &own.path))
    }
}

/// Whether files right in `folder` lie at the head of a glob.
fn reaches(base: &Base, folder: &str) -> bool {
    let steps = |path: &str| path.split('/').filter(|part| !part.is_empty()).count();
    within(folder, &base.path) && steps(folder) - steps(&base.path) <= base.depth
}

/// A fault for each entry of `files` that can only name files out of the group's reach.
pub(super) fn strays(model: &mut Model<'_>, at: &At<'_>) {
    for (entry, whole) in folders::written(&at.group.value.files) {
        let glob = entry.value.as_str();
        let globs = Globs::new(whole.iter().map(|part| part.value.as_str()));
        let made = |base: &Base| at.is_made(&base.path) || at.is_made(glob);
        let far = |base: &Base| !made(base) && !at.scope.meets(model, glob, base);
        if !globs.bases.is_empty() && globs.bases.iter().all(far) {
            let why = format!(
                "`{glob}` is not in this boundary, nor in one that it `uses`. Add it to `paths`, \
                 or its boundary to `uses`"
            );
            model.fault(entry, why);
        }
    }
}
