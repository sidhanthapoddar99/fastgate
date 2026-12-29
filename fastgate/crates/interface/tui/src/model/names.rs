//! Short names: a project by its name, and by its folder where another project has the same
//! name; a worktree by its slot; and which project the folder in view belongs to.

use fastgate_status::Status;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Where a project keeps its other worktrees.
const SLOTS: &str = ".worktrees";

pub(crate) struct Names {
    short: BTreeMap<String, String>,
    projects: Vec<String>,
    /// The folder of each: its main checkout, else the shortest known one.
    folders: BTreeMap<String, String>,
    /// Each known worktree with its project.
    worktrees: BTreeMap<String, String>,
    /// The main checkout of each project, as far as the document tells it.
    mains: BTreeSet<String>,
    /// The checkouts whose project has no other one.
    alone: BTreeSet<String>,
    /// The person's home folder, which a path shows as `~`.
    home: Option<String>,
}

impl Names {
    pub(crate) fn of(doc: &Status, home: Option<&str>) -> Self {
        let mut found = Found::default();
        found.kept(doc);
        found.live(doc);
        Self::from(found, home)
    }

    fn from(found: Found, home: Option<&str>) -> Self {
        let projects: Vec<String> = found.projects.into_iter().collect();
        let mut mains = BTreeSet::new();
        let mut alone = BTreeSet::new();
        let mut folders = BTreeMap::new();
        for project in &projects {
            let trees = found.worktrees.iter().filter(|(_, id)| *id == project);
            let trees: Vec<&str> = trees.map(|(path, _)| path.as_str()).collect();
            let main = main(&trees, split_id(project).0);
            // Without a main checkout, the shortest known one stands for the project's folder.
            let shortest = trees
                .iter()
                .min_by_key(|path| path.len())
                .map(|p| (*p).to_owned());
            if let Some(folder) = main.clone().or(shortest) {
                folders.insert(project.clone(), folder);
            }
            mains.extend(main);
            // A slot alone says that there is a main checkout beside it.
            if let [only] = trees.as_slice()
                && split_slot(only).is_none()
            {
                alone.insert((*only).to_owned());
            }
        }
        Self {
            short: short(&projects, &folders),
            folders,
            projects,
            worktrees: found.worktrees,
            mains,
            alone,
            home: home.filter(|h| h.len() > 1).map(str::to_owned),
        }
    }

    /// The main checkouts of the projects with more than one.
    pub(crate) fn mains(&self) -> impl Iterator<Item = &str> {
        self.mains.iter().map(String::as_str)
    }

    /// A path with `~` for the home folder.
    pub(crate) fn path(&self, path: &str) -> String {
        let home = self.home.as_deref();
        match home.and_then(|home| path.strip_prefix(home)) {
            Some("") => "~".into(),
            Some(rest) if rest.starts_with(SEPARATORS) => format!("~{rest}"),
            _ => path.to_owned(),
        }
    }

    /// Every project the document names, by ID.
    pub(crate) fn projects(&self) -> &[String] {
        &self.projects
    }

    /// Its name, and where another project has the same name, the end of its folder that tells
    /// them apart, as `fastgate (fast-gate)`. Every place that shows a project shows this.
    pub(crate) fn project(&self, id: &str) -> String {
        self.short
            .get(id)
            .cloned()
            .unwrap_or_else(|| split_id(id).0.to_owned())
    }

    /// The project's folder, where a checkout of it is known.
    pub(crate) fn folder(&self, id: &str) -> Option<&str> {
        self.folders.get(id).map(String::as_str)
    }

    /// `slot-3`, or `main` for the project's main checkout. Any other folder keeps its own name.
    pub(crate) fn worktree(&self, path: &str) -> String {
        if let Some((_, slot)) = split_slot(path) {
            return slot.to_owned();
        }
        let path = path.trim_end_matches(SEPARATORS);
        if self.mains.contains(path) {
            return "main".into();
        }
        path.rsplit(SEPARATORS).next().unwrap_or(path).to_owned()
    }

    /// ` in slot-3`, after the name of a run. Nothing for the only checkout of a project, because
    /// the project says it already.
    pub(crate) fn within(&self, path: &str) -> String {
        if self.alone.contains(path.trim_end_matches(SEPARATORS)) {
            return String::new();
        }
        format!(" in {}", self.worktree(path))
    }

    /// The project whose known worktree holds this folder: the innermost one. The checkout that
    /// a known slot lies in counts too, so a slot where nothing ran yet has its project.
    pub(crate) fn here(&self, folder: &Path) -> Option<String> {
        let known = self.worktrees.iter().map(|(path, id)| (path.as_str(), id));
        let around = known
            .clone()
            .filter_map(|(path, id)| split_slot(path).map(|(main, _)| (main, id)));
        known
            .chain(around)
            .filter(|(path, _)| folder.starts_with(path))
            .max_by_key(|(path, _)| path.len())
            .map(|(_, project)| project.clone())
    }
}

/// The main checkout of a project from all its known ones: the one that holds the slots, else the
/// only one, else the only one with the project's name. `None` when nothing tells them apart.
fn main(trees: &[&str], name: &str) -> Option<String> {
    let around = trees.iter().find_map(|path| split_slot(path));
    let named = |path: &&&str| path.rsplit(SEPARATORS).next() == Some(name);
    let found = match (around, trees) {
        (Some((main, _)), _) => main,
        (None, [only]) => only,
        (None, _) => {
            let mut named = trees.iter().filter(named);
            let first = named.next()?;
            named.next().is_none().then_some(*first)?
        }
    };
    Some(found.to_owned())
}

#[derive(Default)]
struct Found {
    projects: BTreeSet<String>,
    worktrees: BTreeMap<String, String>,
}

impl Found {
    fn project(&mut self, id: &str) {
        if !id.is_empty() && !self.projects.contains(id) {
            self.projects.insert(id.to_owned());
        }
    }

    fn worktree(&mut self, path: &str, project: &str) {
        self.project(project);
        let path = path.trim_end_matches(SEPARATORS);
        if !path.is_empty() && !project.is_empty() && !self.worktrees.contains_key(path) {
            self.worktrees.insert(path.to_owned(), project.to_owned());
        }
    }

    /// From what the store keeps, the newest first, because a folder can change its project.
    fn kept(&mut self, doc: &Status) {
        if let Some(c) = doc.commands.read() {
            for r in &c.runs {
                self.worktree(&r.worktree, &r.project);
            }
            for t in &c.targets {
                self.worktree(&t.worktree, &t.project);
            }
            for cause in &c.causes {
                for place in &cause.places {
                    self.worktree(&place.worktree, &cause.project);
                }
                self.project(&cause.project);
            }
            for d in &c.days {
                self.project(&d.project);
            }
        }
        if let Some(i) = doc.insights.read() {
            for p in &i.projects {
                self.project(&p.project);
            }
        }
        if let Some(v) = doc.vulnerabilities.read() {
            for p in &v.projects {
                self.worktree(&p.root, &p.project);
            }
        }
    }

    /// From what runs now and what was measured.
    fn live(&mut self, doc: &Status) {
        if let Some(q) = doc.queue.read() {
            for r in &q.running {
                self.worktree(&r.worktree.to_string_lossy(), &r.project);
            }
            for w in &q.waiting {
                self.worktree(&w.worktree.to_string_lossy(), &w.project);
            }
        }
        if let Some(builds) = doc.analytics.read().and_then(|a| a.builds.read()) {
            for b in &builds.worktrees {
                let project = b.project.as_deref().unwrap_or_default();
                self.worktree(&b.worktree.to_string_lossy(), project);
            }
        }
    }
}

const SEPARATORS: [char; 2] = ['/', '\\'];

/// The checkout and the slot of a path such as `/work/harbor/.worktrees/slot-3`.
fn split_slot(path: &str) -> Option<(&str, &str)> {
    let path = path.trim_end_matches(SEPARATORS);
    let (folder, slot) = path.rsplit_once(SEPARATORS)?;
    let main = folder.strip_suffix(SLOTS)?.strip_suffix(SEPARATORS)?;
    Some((main, slot))
}

/// The name and the ID of `harbor-3c1d2e4f5a6b`. A name a person chose has no ID.
fn split_id(project: &str) -> (&str, &str) {
    match project.rsplit_once('-') {
        Some((name, id))
            if !name.is_empty()
                && id.len() == 12
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            (name, id)
        }
        _ => (project, ""),
    }
}

/// Each project's label: its name alone where no other project has it; else with the end of its
/// folder that tells it from the others of that name; else, where no folder does, its whole ID.
fn short(projects: &[String], folders: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut by_name: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for project in projects {
        by_name
            .entry(split_id(project).0)
            .or_default()
            .push(project);
    }
    let mut out = BTreeMap::new();
    for (name, same) in by_name {
        if let [only] = same.as_slice() {
            out.insert((*only).clone(), name.to_owned());
            continue;
        }
        let parts: Vec<Vec<&str>> = same
            .iter()
            .map(|p| folders.get(*p).map_or_else(Vec::new, |f| above(f, name)))
            .collect();
        let ends: Vec<Option<String>> = (0..same.len()).map(|at| end(&parts, at)).collect();
        for (project, end) in same.iter().zip(&ends) {
            let told = end
                .as_ref()
                .filter(|end| ends.iter().filter(|e| e.as_ref() == Some(*end)).count() == 1);
            let shown = match told {
                Some(end) => format!("{name} ({end})"),
                None => (*project).clone(),
            };
            out.insert((*project).clone(), shown);
        }
    }
    out
}

/// The folders of `path`, innermost first, without its last one where that is the project's
/// name, because the name says it already.
fn above<'a>(path: &'a str, name: &str) -> Vec<&'a str> {
    let mut parts: Vec<&str> = path
        .split(SEPARATORS)
        .filter(|p| !p.is_empty())
        .rev()
        .collect();
    if parts.first() == Some(&name) {
        parts.remove(0);
    }
    parts
}

/// The fewest of `parts[at]`, innermost first, that no other's as many end with, joined as a
/// path; all of them where fewer do not; `None` without any.
fn end(parts: &[Vec<&str>], at: usize) -> Option<String> {
    let mine = &parts[at];
    let alone = |k: &usize| {
        let others = parts.iter().enumerate().filter(|(other, _)| *other != at);
        others
            .into_iter()
            .all(|(_, p)| p.get(..*k) != mine.get(..*k))
    };
    let k = (1..=mine.len()).find(alone).unwrap_or(mine.len());
    let mut end: Vec<&str> = mine.get(..k)?.to_vec();
    end.reverse();
    (!end.is_empty()).then(|| end.join("/"))
}

#[cfg(test)]
mod tests;
