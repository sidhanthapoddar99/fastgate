//! The rules for the lines of one file.

use super::packages::Found;
use super::text::{computed, imports};
use super::{Scan, Why, is_code};
use crate::imports::{calls, folder, join, lines, quoted};
use aho_corasick::AhoCorasick;
use std::sync::OnceLock;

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

fn walks_matcher() -> &'static AhoCorasick {
    static MATCHER: OnceLock<AhoCorasick> = OnceLock::new();
    MATCHER.get_or_init(|| AhoCorasick::new(WALKS).expect("static WALKS compile"))
}

fn starts_matcher() -> &'static AhoCorasick {
    static MATCHER: OnceLock<AhoCorasick> = OnceLock::new();
    MATCHER.get_or_init(|| AhoCorasick::new(STARTS).expect("static STARTS compile"))
}

/// A line that is a comment as a whole. Code can stand behind a short one.
fn is_comment(line: &str) -> bool {
    line.starts_with("* ")
        || line.starts_with("/*") && line.find("*/").is_none_or(|end| end + 2 == line.len())
}

/// Outgoing graph updates collected for one scanned file.
#[derive(Default)]
pub(super) struct NodeOut {
    pub(super) edges: Vec<(usize, usize, Why)>,
    pub(super) builds: Vec<(String, usize, Why)>,
    pub(super) wide: Option<(usize, &'static str)>,
}

impl NodeOut {
    pub(super) fn edge(&mut self, to: usize, line: usize, why: Why) {
        self.edges.push((to, line, why));
    }

    pub(super) fn widen(&mut self, line: usize, why: &'static str) {
        if self.wide.is_none() {
            self.wide = Some((line, why));
        }
    }
}

/// Per-file invariants computed once before scanning its lines.
struct FileCtx<'a> {
    from: &'a str,
    folder: &'a str,
    package: &'a str,
    side: bool,
    strict: bool,
    need_named: bool,
}

impl Scan {
    pub(super) fn jest(&self, at: usize, out: &mut NodeOut) {
        let Some(names) = self.packages.jest.get(&at) else {
            return;
        };
        let ctx = self.file_ctx(at, false);
        for name in names {
            self.name(&ctx, name, 0, out);
        }
    }

    fn file_ctx(&self, at: usize, need_named: bool) -> FileCtx<'_> {
        let from = self.paths.names[at].as_str();
        let package = self
            .packages
            .of(from)
            .map_or("", |own| self.packages.all[own].folder.as_str());
        FileCtx {
            from,
            folder: folder(from),
            package,
            side: self.side.contains(from),
            strict: self.strict.contains(&at),
            need_named,
        }
    }

    pub(super) fn file(&self, at: usize, text: &str, test: bool, out: &mut NodeOut) {
        let need_named = test && PLACE.iter().any(|word| text.contains(word));
        let ctx = self.file_ctx(at, need_named);
        // With an odd number of backticks nobody can say what stands in a template.
        let templates = ctx.side && text.matches('`').count().is_multiple_of(2);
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
            named |= self.texts(&ctx, (number, line), before, inert, out);
            if !comment && ctx.strict && computed(line, &text[start..]) {
                out.widen(number, "it imports a name that is computed");
            }
            if ctx.side && walks_matcher().is_match(line) && calls(line, &WALKS) {
                out.widen(number, "it walks through folders");
            }
            if ctx.side
                && starts_matcher().is_match(line)
                && let Some(own) = self.packages.of(ctx.from)
            {
                out.edge(self.groups[own].1, number, Why::Starts);
            }
            ticks += line.matches('`').count();
            before = line;
        }
        if need_named && !named {
            out.widen(0, "it uses its own path and names no file");
        }
    }

    /// Every text of one line. `inert` says where an import is only written down. Returns whether
    /// a text names something in the checkout.
    fn texts(
        &self,
        ctx: &FileCtx<'_>,
        (number, line): (usize, &str),
        before: &str,
        inert: impl Fn(usize) -> bool,
        out: &mut NodeOut,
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
                self.import(ctx, spec, number, out);
            }
            for part in spec.split(['{', '}']) {
                named |= self.name(ctx, part.trim_end_matches('$'), number, out);
            }
        }
        named
    }

    fn import(&self, ctx: &FileCtx<'_>, spec: &str, line: usize, out: &mut NodeOut) {
        match self.packages.resolve(&self.paths, ctx.from, spec) {
            Found::Outside => {}
            Found::Nothing if ctx.strict => {
                out.widen(line, "it imports a name that leads to no known file");
            }
            found => {
                link(found, line, Why::Import, out);
            }
        }
    }

    /// A text that may name a file or a package. Says whether the checkout holds it.
    fn name(&self, ctx: &FileCtx<'_>, text: &str, line: usize, out: &mut NodeOut) -> bool {
        let text = text.trim_start_matches("<rootDir>/").trim_end_matches('/');
        if text.is_empty() || text.contains(char::is_whitespace) {
            return false;
        }
        let has_slash = text.contains('/');
        let code = is_code(text);
        if !has_slash && !code && !ctx.side && !ctx.need_named {
            return false;
        }
        let mut found = false;
        if has_slash || code {
            for top in [ctx.folder, ctx.package, ""] {
                let place = join(top, text).map_or(Found::Nothing, |path| {
                    self.packages.place(&self.paths, &path)
                });
                found |= link(place, line, Why::Names, out);
            }
        }
        let relative = text.starts_with('.');
        if !found
            && !relative
            && (has_slash || ctx.side && !self.packages.named(text).is_empty())
        {
            let place = self.packages.resolve(&self.paths, ctx.from, text);
            found = link(place, line, Why::Names, out);
        }
        // Test code joins paths from parts, so the end of a path counts too.
        let tail = text.trim_start_matches(['.', '/']);
        if code && ctx.side && !found {
            for to in self.paths.ending(tail) {
                out.edge(to, line, Why::Names);
            }
        }
        found || (ctx.need_named && self.paths.has_ending(tail))
    }
}

fn link(found: Found, line: usize, why: Why, out: &mut NodeOut) -> bool {
    let Found::Here { files, builds } = found else {
        return false;
    };
    for to in files {
        out.edge(to, line, why);
    }
    for output in builds {
        out.builds.push((output, line, why));
    }
    true
}
