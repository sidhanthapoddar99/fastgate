//! The modules of the project that a Python script imports. They count as the script does.

use super::follow::joined;
use super::source::Source;
use super::{Line, Reader, base};
use std::path::{Path, PathBuf};

impl Reader<'_> {
    /// Counts each module of the project that the script at `path` imports, and what these import.
    pub(super) fn modules(&mut self, path: &Path, line: &Line) {
        if path.extension().is_none_or(|ending| ending != "py") {
            return;
        }
        let mut places = line.folders.clone();
        let given = self.envs[line.entry].get("PYTHONPATH");
        let given = given.into_iter().flat_map(|paths| paths.split(':'));
        places.extend(given.filter_map(|path| {
            joined(self.files, Path::new(""), path).map(std::borrow::Cow::into_owned)
        }));
        let mut next = vec![path.to_owned()];
        while let Some(path) = next.pop() {
            let source = self.sources.get(self.files, &path);
            let Some(Source::Other(text)) = source.as_deref() else {
                continue;
            };
            let own = path.parent().unwrap_or(Path::new(""));
            // Python runs the packages around a module first.
            let around = own.ancestors().map(|folder| folder.join("__init__.py"));
            let named = imports(text).into_iter();
            let named = named.flat_map(|name| name.files(own, &places));
            for file in around.chain(named) {
                if self.files.lists(&file) && self.found.sources.insert(file.clone()) {
                    next.push(file);
                }
            }
        }
    }
}

/// The file behind `python -m <module>`, from the folder where the command starts.
pub(super) fn started(words: &[String]) -> Option<[String; 2]> {
    let mut words = words.iter();
    words.find(|word| base(word).starts_with("python"))?;
    words.find(|word| *word == "-m")?;
    let place = words.next()?.replace('.', "/");
    Some([format!("{place}.py"), format!("{place}/__main__.py")])
}

/// One module as an import names it.
#[derive(Debug, PartialEq, Eq)]
struct Module {
    /// The dots in front: how many folders up from its importer it begins, and one more.
    up: usize,
    parts: Vec<String>,
}

impl Module {
    fn new(name: &str) -> Self {
        let rest = name.trim_start_matches('.');
        let parts = rest.split('.').filter(|part| !part.is_empty());
        Self {
            up: name.len() - rest.len(),
            parts: parts.map(str::to_owned).collect(),
        }
    }

    /// Where it can lie: a file or a package, with each package around it.
    fn files(&self, own: &Path, places: &[PathBuf]) -> Vec<PathBuf> {
        let from: Vec<&Path> = match self.up {
            0 => places.iter().map(PathBuf::as_path).chain([own]).collect(),
            up => own.ancestors().nth(up - 1).into_iter().collect(),
        };
        let mut found = Vec::new();
        for place in from {
            let mut at = place.to_owned();
            for part in &self.parts {
                at.push(part);
                found.push(at.join("__init__.py"));
            }
            if !self.parts.is_empty() {
                found.push(at.with_extension("py"));
            }
        }
        found
    }
}

/// Each module that a line of `text` imports, and each name that it takes from one, because that
/// can be a module too.
fn imports(text: &str) -> Vec<Module> {
    let mut found = Vec::new();
    let mut lines = text.lines().map(plain);
    while let Some(line) = lines.next() {
        if let Some(names) = line.strip_prefix("import ") {
            found.extend(names.split(',').filter_map(first).map(Module::new));
        } else if let Some((from, names)) = line
            .strip_prefix("from ")
            .and_then(|line| line.split_once(" import"))
        {
            let mut names = names.to_owned();
            while names.contains('(') && !names.contains(')') || names.ends_with('\\') {
                let Some(more) = lines.next() else { break };
                names = format!("{} {more}", names.trim_end_matches('\\'));
            }
            let from = from.trim();
            let dot = if from.ends_with('.') { "" } else { "." };
            let names = names.split([',', '(', ')']).filter_map(first);
            found.push(Module::new(from));
            found.extend(names.map(|name| Module::new(&format!("{from}{dot}{name}"))));
        }
    }
    found
}

fn plain(line: &str) -> &str {
    let code = line.split_once('#').map_or(line, |(code, _)| code);
    code.trim()
}

/// The name itself, without what it is called here.
fn first(name: &str) -> Option<&str> {
    name.split_whitespace().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_names_its_modules_in_each_form() {
        let text = "import os, a.b as c  # and d\n    from .x import (y,\n  z as w)\nfrom .. import q\n\
                    from p import \\\n    r\nimportant = 1\n";
        let shown = |module: Module| format!("{}{}", ".".repeat(module.up), module.parts.join("."));
        let found: Vec<String> = imports(text).into_iter().map(shown).collect();
        assert_eq!(
            found,
            ["os", "a.b", ".x", ".x.y", ".x.z", "..", "..q", "p", "p.r"]
        );
    }

    #[test]
    fn a_module_lies_beside_its_importer_or_where_the_command_starts() {
        let files = |name: &str| {
            let found = Module::new(name).files(Path::new("t/in"), &[PathBuf::new()]);
            let found: Vec<_> = found
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            found.join(" ")
        };
        assert_eq!(
            files("a"),
            "a/__init__.py a.py t/in/a/__init__.py t/in/a.py"
        );
        assert_eq!(files("..a.b"), "t/a/__init__.py t/a/b/__init__.py t/a/b.py");
        assert_eq!(files(".."), "");
    }
}
