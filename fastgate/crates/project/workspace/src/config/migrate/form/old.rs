//! The old config, read with the old loader: every value in force with its place, before a name in
//! it is resolved.

use crate::config::keys::project::ProjectFile;
use crate::config::load::{EXTRA_FILE, Find, LOCAL_FILE, LoadOptions, Loaded, load, load_given, load_global};
use crate::config::migrate::form::comments::Comments;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, toml_doc};
use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What each program reads beyond its own folder, in the old form.
pub(super) const READS: &str = ".fastgate/reads.toml";

pub(super) struct Old {
    pub root: PathBuf,
    pub project: ProjectFile,
    /// Every value that a file set, merged.
    pub tree: Node,
    /// `.fastgate/reads.toml`.
    pub reads: Option<Node>,
    /// The old files of the project with their text, from the main folder.
    pub files: BTreeMap<PathBuf, String>,
    /// Files outside the project that the config included.
    pub outside: Vec<PathBuf>,
    /// Every file of the project that Git does not ignore, with `/` between folders.
    pub paths: Vec<String>,
}

/// Whether the files that a person keeps for themselves count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Own {
    With,
    Without,
}

impl Old {
    /// Reads the project whose `fastgate.toml` lies in `root`.
    pub fn read(root: &Path, own: Own) -> Result<Self, Vec<Diagnostic>> {
        let options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
        let loaded = match own {
            Own::With => load(&options)?,
            Own::Without => load_given(&options, blank(root))?,
        };
        Self::of(loaded)
    }

    fn of(loaded: Loaded) -> Result<Self, Vec<Diagnostic>> {
        let root = loaded.root.clone();
        let mut files = BTreeMap::new();
        let mut outside = Vec::new();
        let named = loaded.layers.iter().filter_map(|layer| layer.file.clone());
        let found = loaded.consulted_files.keys().cloned().chain(named);
        for file in found.chain([root.join(READS)]) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            match file.strip_prefix(&root) {
                Ok(inside) => {
                    files.insert(inside.to_owned(), text);
                }
                Err(_) if !outside.contains(&file) => outside.push(file),
                Err(_) => {}
            }
        }
        let reads = match files.get(Path::new(READS)) {
            Some(text) => Some(toml_doc::parse(text, Path::new(READS))?),
            None => None,
        };
        Ok(Self {
            paths: paths(&root),
            root,
            project: loaded.project,
            tree: loaded.tree,
            reads,
            files,
            outside,
        })
    }

    /// The home file in `home`. It has no boundaries, so only its tree counts.
    pub fn home(home: &Path) -> Result<Self, Vec<Diagnostic>> {
        let loaded = load_global(home)?;
        let mut files = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(&loaded.file) {
            files.insert(PathBuf::from("fastgate.toml"), text);
        }
        let mut tree = loaded.tree;
        inside(&mut tree, home);
        Ok(Self {
            root: home.to_owned(),
            project: ProjectFile::default(),
            tree,
            reads: None,
            files,
            outside: Vec::new(),
            paths: Vec::new(),
        })
    }

    pub fn comments(&self) -> Comments {
        let mut comments = Comments::default();
        for (file, text) in &self.files {
            if file.extension().is_some_and(|e| e == "toml" || e == "yaml") {
                comments.add(file, text);
            }
        }
        comments
    }

    /// The line of the file that `source` names, without the space around it.
    pub fn line(&self, source: &Source) -> String {
        let Source::File { file, line, .. } = source else {
            return String::new();
        };
        let text = self.files.get(file).map_or("", String::as_str);
        let line = text.lines().nth((*line as usize).saturating_sub(1));
        masked(line.unwrap_or_default().trim())
    }

    /// Whether some file set the value at `path`, so it is no default.
    pub fn sets(&self, path: &[&str]) -> bool {
        self.tree.at(path).is_some()
    }
}

/// Names each file from `root`, as the files of a project are named.
fn inside(node: &mut Node, root: &Path) {
    let short = |source: &mut Source| {
        if let Source::File { file, .. } = source
            && let Ok(inside) = file.strip_prefix(root)
        {
            *file = inside.to_owned();
        }
    };
    short(&mut node.source);
    if let Some(table) = node.table_mut() {
        for entry in table.entries.values_mut() {
            short(&mut entry.key_source);
            inside(&mut entry.node, root);
        }
    }
}

/// The value of a variable whose name looks like a secret is not shown.
fn masked(line: &str) -> String {
    match line.split_once('=') {
        Some((name, _)) if fastgate_base::secret::is_secret_name(name.trim().trim_matches('"')) => {
            format!("{name}= {}", fastgate_base::secret::MASK)
        }
        _ => line.to_owned(),
    }
}

/// The files that a person keeps for themselves, with nothing in them.
fn blank(root: &Path) -> Vec<(PathBuf, String)> {
    own_files(root)
        .into_iter()
        .map(|file| {
            let json = file.extension().is_some_and(|e| e == "json");
            (file, if json { "{}" } else { "" }.to_owned())
        })
        .collect()
}

/// The files that hold only for this checkout, as far as they are there.
pub(super) fn own_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join(LOCAL_FILE), root.join(EXTRA_FILE)];
    if let Ok(folder) = std::fs::read_dir(root.join(".fastgate/local")) {
        let inside = folder.filter_map(|entry| Some(entry.ok()?.path()));
        files.extend(inside.filter(|path| path.extension().is_some_and(|e| e == "toml")));
    }
    files.retain(|file| file.is_file());
    files.sort();
    files
}

fn paths(root: &Path) -> Vec<String> {
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    let files = walk.filter_map(|entry| {
        let entry = entry.ok()?;
        let file = entry.file_type()?.is_file();
        let path = entry.path().strip_prefix(root).ok()?;
        file.then(|| path.to_string_lossy().replace('\\', "/"))
    });
    files.collect()
}
