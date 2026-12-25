//! The projects of TypeScript. A project file without files of its own stands for the ones that it
//! refers to, as `tsc -b` takes it.

use super::{Facts, known};
use crate::init::tree::{folder, join, resolve, upward};
use serde_json::Value as Json;
use std::collections::BTreeSet;
use std::sync::Arc;

/// The name that TypeScript looks for.
pub(crate) const USUAL: &str = "tsconfig.json";

/// What a project file says.
struct Project {
    /// Whether it takes files itself, not only by the projects that it refers to.
    own: bool,
    /// The project files that it refers to, from the main folder.
    refers: Vec<String>,
}

/// A config that can't be found or read, so nobody knows what it says.
struct Unknown;

impl Facts<'_> {
    /// The project file that TypeScript finds for code in `root`.
    pub(crate) fn tsconfig(&self, root: &str) -> Option<String> {
        let mut places = upward(root).map(|folder| join(folder, USUAL));
        places.find(|file| self.is_file(file))
    }

    /// Each project to look at for `files`, in their order: the file itself when it has files of its
    /// own or when that can't be told, else the ones that it refers to.
    pub(crate) fn projects(&self, files: &[String]) -> Vec<String> {
        let mut found = Vec::new();
        for file in files {
            let behind = match self.project(file) {
                Some(project) if !project.own => self.behind(file, project),
                _ => Vec::new(),
            };
            let these = if behind.is_empty() {
                vec![file.clone()]
            } else {
                behind
            };
            for file in these {
                if !found.contains(&file) {
                    found.push(file);
                }
            }
        }
        found
    }

    /// The projects that `file` stands for, also through others that only refer.
    fn behind(&self, file: &str, project: Project) -> Vec<String> {
        let mut left = project.next();
        let mut seen = BTreeSet::from([file.to_owned()]);
        let mut found = Vec::new();
        while let Some(file) = left.pop() {
            if !seen.insert(file.clone()) {
                continue;
            }
            let project = self.project(&file);
            // What is wrong with a file that nobody can read, the tool says best.
            if project.as_ref().is_none_or(|project| project.own) {
                found.push(file);
            }
            left.extend(project.map_or_else(Vec::new, Project::next));
        }
        found
    }

    /// `None` when `file` can't be read, or refers to something outside the main folder.
    fn project(&self, file: &str) -> Option<Project> {
        let says = self.says(file)?;
        let mut refers = Vec::new();
        let references = says.get("references").and_then(Json::as_array);
        for at in references.into_iter().flatten() {
            let path = resolve(folder(file), at.get("path")?.as_str()?)?;
            refers.push(match path.ends_with(".json") {
                true => path,
                false => join(&path, USUAL),
            });
        }
        let own = refers.is_empty() || self.takes_files(file).unwrap_or(true);
        Some(Project { own, refers })
    }

    /// Without `files` and `include` a project takes its whole folder.
    fn takes_files(&self, file: &str) -> Result<bool, Unknown> {
        let list = |key| self.holds(file, key, &mut BTreeSet::new());
        let lists = [list("files")?, list("include")?];
        Ok(lists.contains(&Some(true)) || lists == [None, None])
    }

    /// Whether the list `key` of `file` holds something. The one of a config that it extends counts
    /// when it has none itself, the last such config first.
    fn holds(
        &self,
        file: &str,
        key: &str,
        seen: &mut BTreeSet<String>,
    ) -> Result<Option<bool>, Unknown> {
        let says = self.says(file).ok_or(Unknown)?;
        if let Some(list) = says.get(key).and_then(Json::as_array) {
            return Ok(Some(!list.is_empty()));
        }
        let extends = match says.get("extends") {
            Some(Json::Array(names)) => names.iter().collect(),
            other => Vec::from_iter(other),
        };
        for name in extends.into_iter().rev() {
            let name = name.as_str().ok_or(Unknown)?;
            let parent = self.extended(folder(file), name).ok_or(Unknown)?;
            if seen.insert(parent.clone())
                && let Some(said) = self.holds(&parent, key, seen)?
            {
                return Ok(Some(said));
            }
        }
        Ok(None)
    }

    /// The config that `extends` names in a file in `dir`: a path, or one in a package.
    fn extended(&self, dir: &str, name: &str) -> Option<String> {
        let near = |path: String| {
            let names = [path.clone(), format!("{path}.json"), join(&path, USUAL)];
            names.into_iter().find(|path| self.is_file(path))
        };
        if name.starts_with('.') {
            return near(resolve(dir, name)?);
        }
        let mut shelves = upward(dir).map(|dir| join(dir, "node_modules"));
        shelves.find_map(|shelf| near(join(&shelf, name)))
    }

    /// TypeScript's settings can hold comments and a comma at the end.
    fn says(&self, path: &str) -> Option<Arc<Json>> {
        let read = || {
            let text = self.text(path)?;
            let json = jsonc_parser::parse_to_serde_value(&text, &Default::default());
            json.ok().map(Arc::new)
        };
        known(&mut self.objects.borrow_mut(), path, read)
    }
}

impl Project {
    /// What to look at next, the first one last.
    fn next(self) -> Vec<String> {
        self.refers.into_iter().rev().collect()
    }
}
