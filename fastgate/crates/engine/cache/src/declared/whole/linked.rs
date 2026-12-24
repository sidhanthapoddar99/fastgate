//! The folders that a target's links lead to. A test opens the files behind a link to a folder as
//! if they lay where the link is, so the files Git lists in that folder count for every target
//! whose tests reach the link, whatever its boundary's filters leave out, docs included. The link's
//! own text counts too, so a link that leads elsewhere changes the key though neither folder did.
//! A link in such a folder leads on in the same way, to the end.
//!
//! The rows come from the checkout's listing, so nothing is walked. A folder that Git ignores holds
//! no listed file: the walk of the ignored folders stands for it, where an output, a cache or an
//! installed package keeps its own evidence.

use super::{Links, Listing, Request, Whole, kept::scopes};
use crate::Unkeyable;
use crate::declared::stamps::from_project;
use crate::files::ignored::{Entries, Through, Wanted};
use crate::input::{InputKind, InputStamp};
use fastgate_workspace::select::{Leads, Pattern};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Included, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Whole {
    /// The stamps of each listed link that `reaches` holds and of the files Git lists behind every
    /// link it holds, placed by their path from the project's folder `prefix`. A path that nothing
    /// can stand for, such as a repository of its own behind a link, leaves the target no key.
    pub(super) fn linked(
        &mut self,
        reaches: &dyn Fn(&Path) -> bool,
        prefix: &Path,
    ) -> Result<Vec<InputStamp>, Unkeyable> {
        let listed = self.links.iter().filter(|(link, _)| reaches(link));
        let listed: Vec<_> = listed.cloned().collect();
        let ignored = self.ignored.links.iter().filter(|(link, _)| reaches(link));
        let mut folders: Vec<PathBuf> = ignored.map(|(_, folder)| folder.clone()).collect();
        let mut stamps = Vec::new();
        for (link, folder) in listed {
            stamps.extend(self.stamp(&link, prefix)?);
            folders.push(folder);
        }
        let links = self.links.iter().chain(&self.ignored.links);
        let mut folders = behind_all(links, folders);
        // A folder inside another one that counts adds nothing.
        folders.dedup_by(|inner, outer| inner.starts_with(outer));
        let files = Arc::clone(&self.kept.files);
        for folder in &folders {
            let top = folder.as_os_str().is_empty();
            let paths = if top {
                files.listed()
            } else {
                files.listed_under(folder)
            };
            for path in paths {
                stamps.extend(self.stamp(Path::new(path), prefix)?);
            }
        }
        self.behind = folders;
        Ok(stamps)
    }

    /// The stamp of the listed path `inside`, relative to the checkout's top, also of one that a
    /// look over some folders did not read.
    fn stamp(&self, inside: &Path, prefix: &Path) -> Result<Option<InputStamp>, Unkeyable> {
        let files = &self.kept.files;
        let stamp = files.stamp(inside, InputKind::Content, Some(self.until))?;
        Ok(stamp.map(|stamp| stamp.at(from_project(inside, prefix).into_owned())))
    }

    /// The folders of the checkout, relative to its top, under which this target counts the files
    /// Git lists because a link that its tests reach leads there. Empty for a target whose key
    /// holds every listed file anyway.
    pub fn linked_folders(&self) -> &[PathBuf] {
        &self.behind
    }

    /// The files and folders of Git's list that the counted links which Git never lists lead to,
    /// relative to the checkout's top. An edit there changes the key.
    pub fn hidden_ends(&self) -> impl Iterator<Item = &PathBuf> {
        let files = &self.kept.files;
        let ends = self.ignored.ends.iter();
        ends.filter(|end| files.lists(end) || files.holds_folder(end))
    }
}

/// Whom the links are followed for. Two targets of one boundary that the same leads to, and that
/// read the same, follow the same ones.
pub(super) struct Reader {
    target: String,
    boundary: String,
    globs: [Vec<Pattern>; 2],
}

impl Reader {
    pub(super) fn new(target: &str, boundary: String, wanted: &Wanted) -> Self {
        Self {
            target: target.to_owned(),
            boundary,
            globs: [wanted.reads.clone(), wanted.also.clone()],
        }
    }

    pub(super) fn same(&self, other: &Self, leads: &Leads) -> bool {
        self.boundary == other.boundary
            && self.globs == other.globs
            && leads.alike(&self.target, &other.target)
    }
}

/// Where the links in ignored folders lead on from `target`: behind each link that its tests reach,
/// and in each entry that a rule leads from.
pub(super) fn through(
    listing: &Listing<'_>,
    request: &Request<'_>,
    links: &Links,
    entries: &Entries,
) -> Result<Through, Unkeyable> {
    let scopes = scopes(
        request,
        listing.root(),
        Path::new(&listing.place.repo.prefix),
    )?;
    if links.is_empty() && scopes.owned().nothing() {
        return Ok(Through::default());
    }
    let ignored = entries.iter().map(|(path, _)| path);
    let led = ignored.filter(|path| scopes.owned().reaches(Path::new(path)));
    let entries = led.map(str::to_owned).collect();
    let reached = links.iter().filter(|(link, _)| scopes.reaches(link));
    let reached = reached.map(|(_, folder)| folder.clone()).collect();
    Ok(Through {
        folders: behind_all(links.iter(), reached),
        entries,
    })
}

/// `folders`, and each folder that one of `links` in one of them leads to, and so on, sorted. Each
/// counts once, so links that lead in a circle end.
fn behind_all<'l>(
    links: impl Iterator<Item = &'l (PathBuf, PathBuf)>,
    mut folders: Vec<PathBuf>,
) -> Vec<PathBuf> {
    if folders.is_empty() {
        return folders;
    }
    let links: BTreeMap<&Path, &PathBuf> = links.map(|(at, to)| (at.as_path(), to)).collect();
    let mut found = BTreeSet::new();
    while let Some(folder) = folders.pop() {
        if found.contains(&folder) {
            continue;
        }
        let inside = links.range::<Path, _>((Included(folder.as_path()), Unbounded));
        let inside = inside.take_while(|(link, _)| link.starts_with(&folder));
        folders.extend(inside.map(|(_, to)| (*to).clone()));
        found.insert(folder);
    }
    found.into_iter().collect()
}
