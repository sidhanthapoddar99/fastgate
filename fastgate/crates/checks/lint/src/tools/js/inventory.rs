//! TypeScript's file inventory: which paths are its sources, which are installed packages, and
//! the absolute paths it lists, each verified.

use fastgate_base::fs::{inspect, link};
use fastgate_diag::findings::finding::{Finding, Place, lexical, slashed};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

/// The endings of the files whose content a pass counts. A patch changes an installed package in
/// place, and the package manager's record of it stays the same.
pub(crate) const COUNTED: &[&str] = &[
    "patch", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "json",
];

/// The endings of every file that TypeScript's inventory can hold.
const KINDS: &[&str] = COUNTED.split_at(1).1;

/// Whether a path is a candidate for TypeScript's JavaScript, TypeScript or JSON inventory.
/// The compiler's report still determines which candidates it actually reads.
pub(crate) fn source(path: &Path) -> bool {
    let ending = path.extension().and_then(|suffix| suffix.to_str());
    ending.is_some_and(|ending| KINDS.contains(&ending))
}

/// Whether a path lies in an installed package tree.
pub(crate) fn dependency(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

/// The files of a TypeScript program. TypeScript names a file by the path that it was found under,
/// so one file can have a name for each link that leads to it.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct Listed {
    /// Every name as TypeScript wrote it, absolute.
    pub named: BTreeSet<String>,
    /// Every file where it lies, absolute.
    pub files: BTreeSet<String>,
    /// What the program depends on: each file where it lies and each link on the way to it. A file
    /// outside the project goes by its name, which a key holds only when it counts what lies there.
    pub read: BTreeSet<String>,
    /// The project name of each file behind a link, and where it lies when that is in the project.
    linked: BTreeMap<String, Option<String>>,
}

impl Listed {
    /// Places each finding in the file where it lies, and gives the names of those outside.
    pub(crate) fn settle(&self, findings: &mut [Finding]) -> Vec<String> {
        let mut outside = Vec::new();
        for file in findings.iter_mut().filter_map(|found| found.file.as_mut()) {
            match self.linked.get(file) {
                Some(Some(real)) => file.clone_from(real),
                Some(None) => outside.push(file.clone()),
                None => {}
            }
        }
        outside
    }

    /// Adds the file that `name`, a name in the project, leads to through a link.
    fn behind(&mut self, root: &Path, name: &Path) -> Option<()> {
        let named = root.join(name);
        let mut read = BTreeSet::new();
        let inside = link::within(root, &named, |path, link| {
            read.extend(link.then(|| path.to_string_lossy().into_owned()));
            true
        });
        let real = match &inside {
            Some(real) => real.clone(),
            None => fastgate_base::path::canonical(&named).ok()?,
        };
        let label = inside
            .as_ref()
            .and_then(|real| real.strip_prefix(root).ok());
        self.linked.insert(slashed(name), label.map(slashed));
        match inside {
            Some(real) => read.insert(real.to_string_lossy().into_owned()),
            None => {
                read = [named.to_string_lossy().into_owned()].into();
                true
            }
        };
        self.read.extend(read);
        self.files.insert(real.to_string_lossy().into_owned());
        real.is_file().then_some(())
    }
}

/// Validate and normalize every native TypeScript entry, including installed libraries.
pub(crate) fn tsc_inventory<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    place: Place<'_>,
) -> Result<Listed, &'static str> {
    let mut listed = Listed::default();
    for path in paths {
        let absolute = Path::new(path);
        if !absolute.is_absolute()
            || path.len() > 4096
            || path.contains(['\r', '\0'])
            || absolute.components().any(|p| p == Component::ParentDir)
        {
            return Err("TypeScript listed an invalid inventory path");
        }
        let absolute = lexical(absolute);
        let source = absolute
            .strip_prefix(place.root)
            .ok()
            .filter(|p| !dependency(p));
        let name = absolute.to_string_lossy().into_owned();
        let plain = match source {
            Some(path) => inspect::regular(place.root, path).ok() == Some(true),
            None => absolute.is_file(),
        };
        if plain {
            listed.files.insert(name.clone());
            listed.read.insert(name.clone());
        }
        let found = plain || source.is_some_and(|path| listed.behind(place.root, path).is_some());
        if !found || !listed.named.insert(name) {
            return Err("TypeScript listed an unverified or repeated inventory path");
        }
    }
    Ok(listed)
}
