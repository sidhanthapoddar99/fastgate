//! The rules for the lines of one file.

use super::packages::{Found, relaxed, texts};
use super::text::{computed, imports};
use super::{Scan, Why, is_code};
use crate::imports::{calls, folder, join, lines, quoted};

const WALKS: [&str; 11] = [
    "readdir",
    "readdirSync",
    "opendir",
    "opendirSync",
    "glob",
    "globSync",
    "fastGlob",
    "globby",
    "fdir",
    "scan",
    "scanSync",
];
const STARTS: [&str; 10] = [
    "child_process",
    "worker_threads",
    "new Worker(",
    "execa",
    "tinyexec",
    "nano-spawn",
    "cross-spawn",
    "Bun.spawn",
    "Bun.$",
    "node:cluster",
];

/// Where a file stands itself.
const PLACE: [&str; 5] = [
    "__dirname",
    "__filename",
    "import.meta.url",
    "import.meta.dirname",
    "import.meta.filename",
];

/// A line that is a comment as a whole. Code can stand behind a short one.
fn is_comment(line: &str) -> bool {
    line.starts_with("* ")
        || line.starts_with("/*") && line.find("*/").is_none_or(|end| end + 2 == line.len())
}

impl Scan {
    pub(super) fn jest(&mut self, at: usize, text: &str) {
        let mut named = Vec::new();
        texts(&relaxed(text)["jest"], &mut named);
        named.iter().for_each(|text| {
            self.name(at, text, 0);
        });
    }

    pub(super) fn file(&mut self, at: usize, text: &str, test: bool) {
        let side = self.side.contains(&self.paths.names[at]);
        // With an odd number of backticks nobody can say what stands in a template.
        let templates = side && text.matches('`').count().is_multiple_of(2);
        let (mut named, mut before, mut ticks) = (false, "", 0);
        for (number, start, line) in lines(text) {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let comment = is_comment(line.trim());
            // Test code holds other code in templates. What that imports is not loaded here.
            let inert = |open: usize| {
                comment || templates && (ticks + line[..open].matches('`').count()) % 2 == 1
            };
            named |= self.texts(at, (number, line), before, inert);
            if !comment && self.strict.contains(&at) && computed(line, &text[start..]) {
                self.graph
                    .widen(at, number, "it imports a name that is computed");
            }
            if side && calls(line, &WALKS) {
                self.graph.widen(at, number, "it walks through folders");
            }
            if side && STARTS.iter().any(|word| line.contains(word)) {
                let own = self.packages.of(&self.paths.names[at]);
                let programs = own.map(|own| self.groups[own].1);
                programs
                    .iter()
                    .for_each(|to| self.graph.edge(at, *to, number, Why::Starts));
            }
            ticks += line.matches('`').count();
            before = line;
        }
        if test && !named && PLACE.iter().any(|word| text.contains(word)) {
            self.graph
                .widen(at, 0, "it uses its own path and names no file");
        }
    }

    /// Every text of one line. `inert` says where an import is only written down. Returns whether
    /// a text names something in the checkout.
    fn texts(
        &mut self,
        at: usize,
        (number, line): (usize, &str),
        before: &str,
        inert: impl Fn(usize) -> bool,
    ) -> bool {
        let mut named = false;
        for (open, spec) in quoted(line, "'\"`").filter(|(_, spec)| spec.len() < 300) {
            // Vite's `./x.ts?worker` is the file too.
            let spec = spec.split('?').next().unwrap_or_default();
            let head = match &line[..open] {
                none if none.trim().is_empty() => before,
                head => head,
            };
            if imports(head) && !spec.contains("${") && !inert(open) {
                self.import(at, spec, number);
            }
            for part in spec.split(['{', '}']) {
                named |= self.name(at, part.trim_end_matches('$'), number);
            }
        }
        named
    }

    fn import(&mut self, at: usize, spec: &str, line: usize) {
        match self
            .packages
            .resolve(&self.paths, &self.paths.names[at], spec)
        {
            Found::Outside => {}
            Found::Nothing if self.strict.contains(&at) => {
                self.graph
                    .widen(at, line, "it imports a name that leads to no known file")
            }
            found => {
                self.link(at, found, line, Why::Import);
            }
        }
    }

    fn link(&mut self, at: usize, found: Found, line: usize, why: Why) -> bool {
        let Found::Here { files, builds } = found else {
            return false;
        };
        files
            .iter()
            .for_each(|to| self.graph.edge(at, *to, line, why));
        for output in builds {
            let node = self.outputs.get(&output).copied().unwrap_or_else(|| {
                let node = self.graph.group(format!("the build output {output}"));
                let own = self.packages.of(&output);
                own.iter()
                    .for_each(|own| self.graph.edge(node, self.groups[*own].0, 0, Why::Builds));
                self.graph.build(node, output.clone());
                self.outputs.insert(output, node);
                node
            });
            self.graph.edge(at, node, line, why);
        }
        true
    }

    /// A text that may name a file or a package. Says whether the checkout holds it.
    fn name(&mut self, at: usize, text: &str, line: usize) -> bool {
        let text = text.trim_start_matches("<rootDir>/").trim_end_matches('/');
        if text.is_empty() || text.contains(char::is_whitespace) {
            return false;
        }
        let (from, code) = (self.paths.names[at].clone(), is_code(text));
        let side = self.side.contains(&from);
        let mut found = false;
        if text.contains('/') || code {
            let package = self
                .packages
                .of(&from)
                .map(|own| self.packages.all[own].folder.clone());
            for top in [folder(&from), package.as_deref().unwrap_or_default(), ""] {
                let place = join(top, text).map_or(Found::Nothing, |path| {
                    self.packages.place(&self.paths, &path)
                });
                found |= self.link(at, place, line, Why::Names);
            }
        }
        let relative = text.starts_with('.');
        if !found
            && !relative
            && (text.contains('/') || side && !self.packages.named(text).is_empty())
        {
            let place = self.packages.resolve(&self.paths, &from, text);
            found = self.link(at, place, line, Why::Names);
        }
        // Test code joins paths from parts, so the end of a path counts too.
        let tail = text.trim_start_matches(['.', '/']);
        if code && side && !found {
            let files: Vec<usize> = self.paths.ending(tail).collect();
            files
                .iter()
                .for_each(|to| self.graph.edge(at, *to, line, Why::Names));
        }
        found || self.paths.ending(tail).next().is_some()
    }
}
