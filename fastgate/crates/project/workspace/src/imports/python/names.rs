//! From a name in a Python file to the files it can mean.

use super::text::{is_dotted, names_of};
use super::{Scan, Why, is_code};
use crate::imports::{file_name, folder, join, upward};

impl Scan {
    /// One `import`, with what stands before it on its line and everything after it.
    pub(super) fn statement(
        &mut self,
        at: usize,
        (head, after): (&str, &str),
        line: usize,
        aliases: &[String],
        side: bool,
    ) {
        if !after.starts_with([' ', '\t', '(', '\\', '*']) {
            return;
        }
        let names = names_of(after);
        let head = head.trim_end();
        let from = head.trim_end_matches(|c: char| c.is_alphanumeric() || "_. \t".contains(c));
        let from = head[from.len()..]
            .rsplit_once("from")
            .filter(|(_, module)| module.starts_with([' ', '\t', '.']));
        let Some((_, module)) = from else {
            names
                .iter()
                .for_each(|name| self.import(at, name, line, Why::Import));
            return;
        };
        let module: String = module.split_whitespace().collect();
        let dots = module.len() - module.trim_start_matches('.').len();
        if dots == 0 {
            self.import(at, &module, line, Why::Import);
            for name in &names {
                self.exact(at, &format!("{module}.{name}"), line, Why::Import);
            }
        } else if !self.relative(at, aliases, (dots, &module[dots..]), &names, line) && side {
            self.graph
                .widen(at, line, "its relative import leads to no known file");
        }
    }

    /// `from ..a import b` from each place where the file stands. Says whether `a` was found.
    fn relative(
        &mut self,
        at: usize,
        aliases: &[String],
        (dots, module): (usize, &str),
        names: &[String],
        line: usize,
    ) -> bool {
        let mut found = false;
        for alias in aliases {
            let up = "../".repeat(dots - 1);
            let Some(base) = join(folder(alias), &format!("{up}{}", module.replace('.', "/")))
            else {
                continue;
            };
            let inside = names
                .iter()
                .map(|name| join(&base, name).unwrap_or_default());
            for path in std::iter::once(base.clone()).chain(inside) {
                for file in [
                    format!("{path}.py"),
                    join(&path, "__init__.py").unwrap_or_default(),
                ] {
                    if let Some(to) = self.paths.at(&file) {
                        self.graph.edge(at, to, line, Why::Import);
                        found = true;
                    }
                }
            }
        }
        found
    }

    /// The longest part of `a.b.c` that is a module. The rest can be a name inside it.
    pub(super) fn import(&mut self, at: usize, name: &str, line: usize, why: Why) {
        let cuts = name.match_indices('.').map(|(cut, _)| cut).rev();
        for end in std::iter::once(name.len()).chain(cuts) {
            if self.exact(at, &name[..end], line, why) {
                return;
            }
        }
    }

    fn exact(&mut self, at: usize, name: &str, line: usize, why: Why) -> bool {
        let found = self.modules(name);
        found
            .iter()
            .for_each(|to| self.graph.edge(at, *to, line, why));
        !found.is_empty()
    }

    /// The files that can be the module `a.b`. A folder that is no package can be on Python's path.
    pub(super) fn modules(&self, name: &str) -> Vec<usize> {
        let path = name
            .split([':', ' '])
            .next()
            .unwrap_or_default()
            .replace('.', "/");
        let mut found = Vec::new();
        for tail in [format!("{path}.py"), format!("{path}/__init__.py")] {
            let top = |name: &String| {
                let above = name
                    .strip_suffix(&tail)
                    .unwrap_or(name)
                    .trim_end_matches('/');
                above.is_empty() || self.paths.at(&format!("{above}/__init__.py")).is_none()
            };
            found.extend(
                self.paths
                    .ending(&tail)
                    .filter(|at| self.paths.aliases(*at).iter().any(top)),
            );
        }
        found
    }

    /// A text that can name a module, a command, or the start of a module's name.
    pub(super) fn module_text(&mut self, at: usize, text: &str, line: usize, aliases: &[String]) {
        let words = text
            .split([' ', ',', ';', '='])
            .filter(|word| *word == text || word.contains('.'));
        for word in words {
            if let Some(module) = self.programs.get(word).cloned() {
                self.import(at, &module, line, Why::Names);
            }
            let dots = word.len() - word.trim_start_matches('.').len();
            if !is_dotted(word.trim_end_matches('.')) && !(dots > 0 && is_dotted(&word[dots..])) {
                continue;
            }
            if let Some(start) = word.strip_suffix('.') {
                // The end of a name that is computed. In prose the point ends a sentence.
                if word == text {
                    self.import(at, start, line, Why::Names);
                    self.below(at, &start.replace('.', "/"), line);
                }
            } else if dots > 0 {
                self.relative(at, aliases, (dots, &word[dots..]), &[], line);
            } else {
                self.import(at, &word.replace(':', "."), line, Why::Names);
                // `from package import *` loads what `__all__` names.
                if word == text && file_name(&aliases[0]) == "__init__.py" {
                    self.relative(at, aliases, (1, word), &[], line);
                }
            }
        }
    }

    /// Test code can read or run what it names: the files of a folder, and what those name.
    pub(super) fn path_text(&mut self, at: usize, text: &str, line: usize) -> bool {
        let mut named = false;
        let path = |word: &&str| *word == text || word.contains('/') || word.ends_with(".py");
        for word in text.split([' ', ',', ';', '=']).filter(path) {
            let mut tail = word.trim_start_matches(['.', '/']).trim_end_matches('/');
            // The end of a path can be computed, so a shorter start of it counts too.
            while !tail.is_empty() && self.paths.ending(tail).next().is_none() {
                tail = folder(tail);
            }
            self.below(at, tail, line);
            named |= !tail.is_empty();
        }
        named
    }

    /// The Python files that a path's end names: one file, or all in the folders.
    fn below(&mut self, at: usize, tail: &str, line: usize) {
        let group = self.named.get(tail).copied().unwrap_or_else(|| {
            let code = |at: &usize| is_code(&self.paths.names[*at]);
            let files: Vec<usize> = self.paths.ending(tail).filter(code).collect();
            let group = match files[..] {
                [] => None,
                [file] => Some(file),
                _ => Some(self.graph.group(format!("{tail}/"))),
            };
            for file in files {
                self.graph.edge(group.unwrap_or(file), file, 0, Why::Names);
            }
            self.named.insert(tail.to_owned(), group);
            group
        });
        if let Some(to) = group {
            self.graph.edge(at, to, line, Why::Names);
        }
    }

    pub(super) fn packages(&mut self, at: usize, start: &str) {
        for above in upward(start) {
            let Some(to) = self
                .paths
                .at(&join(above, "__init__.py").unwrap_or_default())
            else {
                break;
            };
            self.graph.edge(at, to, 0, Why::Package);
        }
    }

    pub(super) fn conftests(&mut self, test: &str) {
        let Some(at) = self.paths.at(test) else {
            return;
        };
        for alias in self.paths.aliases(at) {
            for above in upward(folder(&alias)) {
                if let Some(to) = join(above, "conftest.py").and_then(|path| self.paths.at(&path)) {
                    self.graph.edge(at, to, 0, Why::Conftest);
                }
            }
        }
    }
}
