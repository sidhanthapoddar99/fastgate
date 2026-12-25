//! What a name in an import leads to: packages of the workspace, aliases and paths.

use crate::imports::{Paths, Sources, file_name, folder, join, upward};
use manifest::{Package, aliases_of, matched, remaps};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

mod manifest;

use manifest::{relaxed, texts};

/// The endings that Node, TypeScript and the bundlers try after a path without one.
pub(super) const ENDINGS: [&str; 14] = [
    ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".d.ts", ".vue", ".svelte",
    ".astro", ".mdx", ".json",
];
/// Node's own modules, which need no `node:` before their names.
const BUILT_IN: &str = " assert async_hooks bun buffer child_process cluster console constants crypto dgram \
    diagnostics_channel dns domain events fs http http2 https inspector module net os path perf_hooks process \
    punycode querystring readline repl stream string_decoder sys timers tls trace_events tty url util v8 vm wasi \
    worker_threads zlib ";

/// Where an import leads.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// Files of the checkout, and places in it that no listed file has: the outputs of a build.
    Here {
        files: Vec<usize>,
        builds: Vec<String>,
    },
    /// An installed package or a module of the runtime.
    Outside,
    Nothing,
}

pub(super) struct Packages {
    pub all: Vec<Package>,
    by_folder: HashMap<String, usize>,
    /// Text values from the Jest settings of each manifest that has any.
    pub(super) jest: HashMap<usize, Vec<String>>,
    /// The `paths` of each tsconfig by its folder: a pattern, and the places it stands for.
    aliases: Vec<(String, Vec<(String, String)>)>,
    /// The text of each config that gives names a new meaning.
    remaps: Vec<String>,
    stems: Stems,
}

impl Packages {
    pub(super) fn new(sources: &Sources<'_>, paths: &Paths, configs: &BTreeSet<usize>) -> Self {
        let stems = Stems::new(paths);
        let mut by_folder = HashMap::new();
        let mut jest = HashMap::new();
        let (mut all, mut aliases, mut remaps) = (Vec::new(), Vec::new(), Vec::new());
        for (at, path) in sources.files.keys().enumerate() {
            if !configs.contains(&at) && !(path.ends_with(".json") && super::reads(path)) {
                continue;
            }
            let Some(bytes) = sources.bytes(path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            if file_name(path) == "package.json" {
                let json = relaxed(&text);
                let mut names = Vec::new();
                texts(&json["jest"], &mut names);
                if !names.is_empty() {
                    jest.insert(at, names);
                }
                if configs.contains(&at) {
                    remaps.push(json["jest"].to_string());
                }
                let dir = folder(path);
                by_folder.insert(dir.to_owned(), all.len());
                all.push(Package::new(dir, json));
            } else {
                if configs.contains(&at) {
                    remaps.push(text.to_string());
                }
                if path.ends_with(".json") {
                    aliases.extend(aliases_of(folder(path), &relaxed(&text)));
                }
            }
        }
        remaps.retain(|text| {
            ["alias", "moduleNameMapper"]
                .iter()
                .any(|key| text.contains(key))
        });
        Self {
            all,
            by_folder,
            jest,
            aliases,
            remaps,
            stems,
        }
    }

    /// The nearest package that holds the file.
    pub(super) fn of(&self, path: &str) -> Option<usize> {
        upward(folder(path)).find_map(|above| self.by_folder.get(above).copied())
    }

    /// The packages with this name. A fixture can have the name of a real one.
    pub(super) fn named(&self, name: &str) -> Vec<usize> {
        let named = |at: &usize| !name.is_empty() && self.all[*at].name == name;
        (0..self.all.len()).filter(named).collect()
    }

    /// What `text`, the name in an import of the file `from`, leads to.
    pub(super) fn resolve(&self, paths: &Paths, from: &str, text: &str) -> Found {
        let end = text
            .char_indices()
            .find(|(at, c)| *c == '?' || (*c == '#' && *at > 0));
        let text = &text[..end.map_or(text.len(), |(at, _)| at)];
        if text.starts_with("./") || text.starts_with("../") || text == "." || text == ".." {
            let Some(path) = join(folder(from), text) else {
                return Found::Nothing;
            };
            return match (self.place(paths, &path), self.of(&path)) {
                (Found::Nothing, Some(_)) if !paths.holds(&path) => Found::Here {
                    files: Vec::new(),
                    builds: vec![self.output(paths, &path)],
                },
                (found, _) => found,
            };
        }
        let own = self.of(from);
        if text.starts_with('/') {
            let top = own.map_or("", |at| self.all[at].folder.as_str());
            return self.first(paths, [top, ""].iter().filter_map(|top| join(top, text)));
        }
        let found = self.aliased(paths, from, text);
        if !found.is_empty() {
            return Found::Here {
                files: found,
                builds: Vec::new(),
            };
        }
        if text.starts_with('#') {
            return own.map_or(Found::Nothing, |at| {
                self.entry(paths, at, &self.all[at].imports, text)
            });
        }
        self.package(paths, text)
    }

    /// The files behind an alias, from the tsconfigs above the file or else from any other.
    fn aliased(&self, paths: &Paths, from: &str, text: &str) -> Vec<usize> {
        let above = |folder: &String| upward(self::folder(from)).any(|up| up == folder);
        let (near, far): (Vec<_>, Vec<_>) =
            self.aliases.iter().partition(|(folder, _)| above(folder));
        // Which pattern and which config wins differs per tool, so each one that fits counts.
        let files = |group: Vec<&(String, Vec<(String, String)>)>| -> Vec<usize> {
            let patterns = group.into_iter().flat_map(|(_, patterns)| patterns);
            let places = patterns.filter_map(|(pattern, to)| matched(pattern, to, text));
            places
                .flat_map(|path| self.stems.probe(paths, &path))
                .collect()
        };
        match files(near) {
            none if none.is_empty() => files(far),
            found => found,
        }
    }

    fn package(&self, paths: &Paths, text: &str) -> Found {
        let cut = text
            .match_indices('/')
            .nth(usize::from(text.starts_with('@')));
        let (name, inside) = text.split_at(cut.map_or(text.len(), |(at, _)| at));
        let (mut all, mut outputs) = (Vec::new(), Vec::new());
        for at in self.named(name) {
            match self.entry(paths, at, &self.all[at].entries, &format!(".{inside}")) {
                Found::Here { files, builds } => {
                    all.extend(files);
                    outputs.extend(builds);
                }
                other => return other,
            }
        }
        if !all.is_empty() || !outputs.is_empty() {
            return Found::Here {
                files: all,
                builds: outputs,
            };
        }
        let types = format!("@types/{name}");
        let known = text.contains(':')
            || BUILT_IN.contains(&format!(" {name} "))
            || self
                .all
                .iter()
                .any(|one| one.needs.contains(name) || one.needs.contains(&types));
        if known && !self.remaps.iter().any(|config| remaps(config, name)) {
            Found::Outside
        } else {
            Found::Nothing
        }
    }

    /// The files behind one entry of a package, in all the variants its `package.json` gives.
    fn entry(&self, paths: &Paths, at: usize, entries: &Value, key: &str) -> Found {
        let package = &self.all[at];
        let mut targets = Vec::new();
        for (pattern, value) in entries.as_object().into_iter().flatten() {
            let mut leaves = Vec::new();
            texts(value, &mut leaves);
            targets.extend(leaves.iter().filter_map(|to| matched(pattern, to, key)));
        }
        if targets.is_empty() && package.closed {
            return Found::Nothing;
        } else if targets.is_empty() {
            targets.push(key.to_owned());
        }
        let (mut files, mut builds) = (Vec::new(), Vec::new());
        for target in targets {
            if key.starts_with('#') && !target.starts_with('.') {
                return self.package(paths, &target);
            }
            let Some(path) = join(&package.folder, &target) else {
                return Found::Nothing;
            };
            match self.place(paths, &path) {
                Found::Here { files: more, .. } => files.extend(more),
                _ => builds.push(self.output(paths, &path)),
            }
        }
        Found::Here { files, builds }
    }

    /// The highest place on the way to a missing file that is missing too, such as `pkg/dist`.
    fn output(&self, paths: &Paths, path: &str) -> String {
        let mut tops: Vec<&str> = upward(path).collect();
        tops.reverse();
        let known = |top: &&str| top.is_empty() || paths.holds(top);
        tops.into_iter()
            .find(|top| !known(top))
            .unwrap_or(path)
            .to_owned()
    }

    fn first(&self, paths: &Paths, mut places: impl Iterator<Item = String>) -> Found {
        let found = places
            .find_map(|path| Some(self.place(paths, &path)).filter(|it| *it != Found::Nothing));
        found.unwrap_or(Found::Nothing)
    }

    /// A path from the root, with the endings that a name may leave out.
    pub(super) fn place(&self, paths: &Paths, path: &str) -> Found {
        match self.stems.probe(paths, path) {
            files if files.is_empty() => Found::Nothing,
            files => Found::Here {
                files,
                builds: Vec::new(),
            },
        }
    }
}

/// The files by their paths without an ending.
struct Stems(HashMap<String, Vec<usize>>);

impl Stems {
    fn new(paths: &Paths) -> Self {
        let mut stems: HashMap<String, Vec<usize>> = HashMap::new();
        for at in 0..paths.names.len() {
            for name in paths.aliases(at) {
                for stem in ENDINGS.iter().filter_map(|end| name.strip_suffix(end)) {
                    stems.entry(stem.to_owned()).or_default().push(at);
                }
            }
        }
        Self(stems)
    }

    /// The file at `path`, or each one that the path can mean: with an ending, the source of a
    /// `.js` path, or the index of a folder.
    fn probe(&self, paths: &Paths, path: &str) -> Vec<usize> {
        if let Some(at) = paths.at(path) {
            return vec![at];
        }
        let compiled = [".js", ".jsx", ".mjs", ".cjs"]
            .iter()
            .find_map(|end| path.strip_suffix(end));
        let index = if path.is_empty() {
            "index".to_owned()
        } else {
            format!("{path}/index")
        };
        let stems = [Some(path), compiled, Some(&index)].into_iter().flatten();
        stems
            .filter_map(|stem| self.0.get(stem))
            .flatten()
            .copied()
            .collect()
    }
}

/// The packages of the workspace that `at` depends on, with itself.
pub(super) fn closure(packages: &Packages, at: usize) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut next = vec![at];
    while let Some(at) = next.pop() {
        if found.insert(at) {
            next.extend(
                packages.all[at]
                    .needs
                    .iter()
                    .flat_map(|name| packages.named(name)),
            );
        }
    }
    found
}

#[test]
fn a_file_belongs_to_the_nearest_package_including_the_root() {
    let mut sources = Sources::default();
    for path in ["package.json", "ui/package.json", "ui/lib/package.json"] {
        sources.files.insert(path.into(), Some(b"{}"));
    }
    let paths = Paths::new(&sources);
    let packages = Packages::new(&sources, &paths, &BTreeSet::new());
    let owner = |name| packages.all[packages.of(name).unwrap()].folder.as_str();
    assert_eq!(owner("ui/lib/src/a.ts"), "ui/lib");
    assert_eq!(owner("ui/library/a.ts"), "ui");
    assert_eq!(owner("other/file.ts"), "");
}
