//! Reads each file layer: the global config, the project and its includes, YAML resources, extra JSON and local TOML.

use super::discover::{present, unreadable};
use super::folder::Part;
use super::migrate;
use super::roles;
use super::versions::OLDEST_TOML;
use super::{ConfigFile, EXTRA_FILE, LOCAL_FILE, Layer, LayerKind, boundary_file, include};
use crate::config::de::{Sink, Sourced, read};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value, json_doc, toml_doc, yaml_doc};
use fastgate_base::config_files::OLD_MAIN;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Severity, codes};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Faults and warnings found while reading the layers. A fault in one file never stops the
/// others from being read, so one pass reports them all.
#[derive(Default)]
pub(super) struct Found {
    pub faults: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    /// The old thread numbers that were read as the word they became.
    pub numbers: Vec<migrate::numbers::Number>,
    /// Where each old `[share]` stood, which nothing reads.
    pub shares: Vec<(Source, LayerKind)>,
    pub files: BTreeMap<PathBuf, ConfigFile>,
    /// What each consulted file held: its text, or `None` when it was absent.
    pub contents: BTreeMap<PathBuf, Option<String>>,
    /// Each `.git` the upward walk found absent.
    pub boundaries: Vec<PathBuf>,
    pub include_globs: Option<include::IncludeGlobs>,
    /// What the project still holds of the old layout. Nothing else is reported beside it.
    pub old: Vec<Diagnostic>,
    /// Files' text given in place of what the disk holds, present or not, so a writer can load
    /// what it would write before it writes it.
    pub instead: Vec<(PathBuf, String)>,
    /// Whether the form of fastgate 0.8 is wanted, which only the migration reads.
    pub old_form: bool,
}

impl Found {
    /// The text given in place of `file`, when it is one of the given files.
    fn given(&self, file: &Path) -> Option<&str> {
        let given = self.instead.iter().find(|(path, _)| path == file);
        given.map(|(_, text)| text.as_str())
    }

    /// The files that are given and not on the disk yet.
    pub(super) fn unwritten(&self) -> Vec<PathBuf> {
        let new = self.instead.iter().map(|(file, _)| file);
        new.filter(|file| !file.exists()).cloned().collect()
    }

    /// Sorts diagnostics by severity.
    fn add(&mut self, diags: Vec<Diagnostic>) {
        for d in diags {
            if d.severity == Severity::Warning {
                self.warnings.push(d);
            } else {
                self.faults.push(d);
            }
        }
    }

    /// Adds the given files of the project's folder that the disk does not hold yet to `files`, so
    /// a writer can load a file it is about to make.
    fn add_unwritten(&self, root: &Path, files: &mut Vec<PathBuf>) {
        let new = self.instead.iter().map(|(file, _)| file);
        let new = new.filter(|file| Part::of(root, file).is_some() && !files.contains(file));
        let new: Vec<PathBuf> = new.cloned().collect();
        files.extend(new);
        files.sort();
    }

    pub(super) fn optional_present(&mut self, file: &Path) -> Option<bool> {
        self.files.insert(file.to_owned(), ConfigFile::Optional);
        if self.given(file).is_some() {
            return Some(true);
        }
        let present = self.keep(present(file).map_err(|d| vec![*d]))?;
        if !present {
            self.absent(file);
        }
        Some(present)
    }

    /// Records a consulted file that is not there.
    pub(super) fn absent(&mut self, file: &Path) {
        self.contents.insert(file.to_owned(), None);
    }

    /// Reads a consulted file, or takes the text given in its place.
    pub(in crate::config::load) fn read_file(&mut self, file: &Path) -> Option<String> {
        let text = match self.given(file) {
            Some(text) => Ok(text.to_owned()),
            None => read_regular(file),
        };
        self.read(file, text)
    }

    /// Records the text read from a consulted file.
    pub(super) fn read(&mut self, file: &Path, text: io::Result<String>) -> Option<String> {
        let text = self.keep(text.map_err(|e| vec![unreadable(file, &e)]))?;
        self.contents.insert(file.to_owned(), Some(text.clone()));
        Some(text)
    }

    /// Warns that an old name still works, at the place it was written.
    pub(super) fn deprecated(&mut self, at: &Source, old: &str, what: String) {
        let warning = Diagnostic::warning(&codes::config::DEPRECATED_KEY, what);
        self.warnings.push(at.place(warning, old));
    }

    /// One warning for all old thread numbers and one for all old shares, once every layer is read.
    pub(super) fn warn_of_limits(&mut self) {
        let numbers = std::mem::take(&mut self.numbers);
        self.warnings.extend(migrate::numbers::warning(&numbers));
        let shares = std::mem::take(&mut self.shares);
        self.warnings.extend(migrate::share::warning(&shares));
    }

    /// The value, or `None` with its faults recorded.
    fn keep<T>(&mut self, r: Result<T, Vec<Diagnostic>>) -> Option<T> {
        r.map_err(|d| self.add(d)).ok()
    }
}

/// Which parts this file is allowed to supply.
pub(super) enum MachineRole {
    Home,
    Settings,
    Reserve,
}

/// Read the chosen settings or the home reserve, dropping a moved file's reserve.
pub(super) fn global_layer(file: &Path, role: MachineRole, found: &mut Found) -> Option<Layer> {
    let present = found.optional_present(file);
    found.files.insert(file.to_owned(), ConfigFile::Machine);
    if !present? {
        return None;
    }
    let mut tree = read_toml(Path::new(""), file, found)?;
    let kind = if matches!(role, MachineRole::Reserve) {
        LayerKind::Reserve
    } else {
        LayerKind::Global
    };
    migrate::normalize_layer(&mut tree, &kind, found);
    roles::enforce(&mut tree, &kind, "the machine settings", found);
    if matches!(role, MachineRole::Settings)
        && let Some(reserve) = tree.take(&["reserve"])
    {
        let warning = Diagnostic::warning(
            &codes::config::MOVED_RESERVE,
            "the reserve is read from the fastgate home",
        );
        found
            .warnings
            .push(reserve.key_source.place(warning, "reserve"));
    }
    let mut tree = super::lenient::drop_unknown(tree, &mut found.warnings);
    if matches!(role, MachineRole::Reserve)
        && let Value::Table(table) = &mut tree.value
    {
        table.entries.retain(|key, _| key == "reserve");
    }
    Some(file_layer(kind, file, tree))
}

/// The project file and its includes, then the extra JSON and the local TOML files when present.
/// A file that cannot be read is left out, with its faults recorded.
pub(super) fn project_layers(
    (root, file): (&Path, &Path),
    (project, local): (Option<Layer>, Option<Layer>),
    folder: Vec<Sourced<String>>,
    home: Option<&Path>,
    found: &mut Found,
) -> Vec<Layer> {
    let (mut layers, own) = main_and_includes((root, file), project, folder, home, found);
    let extra = file.with_file_name(EXTRA_FILE);
    if found.optional_present(&extra) == Some(true)
        && let Some(mut tree) = read_document(root, &extra, found, json_doc::parse)
            .and_then(|t| part_root(t, &mut found.faults))
    {
        migrate::normalize_layer(&mut tree, &LayerKind::Extra, found);
        roles::enforce(&mut tree, &LayerKind::Extra, "the extra JSON", found);
        layers.push(file_layer(LayerKind::Extra, &extra, tree));
    }
    layers.extend(local);
    layers.extend(own);
    super::folder::opt_in(root, &mut layers);
    layers
}

pub(super) fn project_layer(
    root: &Path,
    file: &Path,
    running_version: Option<&str>,
    found: &mut Found,
) -> fastgate_diag::Result<Option<Layer>> {
    let Some(mut tree) = read_toml(root, file, found) else {
        return Ok(None);
    };
    if let Some(diag) = super::versions::check(&tree, running_version, Some(OLDEST_TOML)) {
        return Err(diag.into());
    }
    migrate::normalize_layer(&mut tree, &LayerKind::Project, found);
    roles::enforce(&mut tree, &LayerKind::Project, OLD_MAIN, found);
    Ok(Some(file_layer(LayerKind::Project, file, tree)))
}

pub(super) fn local_layer(root: &Path, file: &Path, found: &mut Found) -> Option<Layer> {
    let local = file.with_file_name(LOCAL_FILE);
    if !found.optional_present(&local)? {
        return None;
    }
    let mut tree = read_toml(root, &local, found)?;
    migrate::normalize_layer(&mut tree, &LayerKind::Local, found);
    roles::enforce(&mut tree, &LayerKind::Local, "the local TOML", found);
    Some(file_layer(LayerKind::Local, &local, tree))
}

/// The project file and its includes, then one person's files of the project's folder. The
/// include globs are in the project file, so when it cannot be read there is no include to read
/// either.
fn main_and_includes(
    (root, file): (&Path, &Path),
    project: Option<Layer>,
    folder: Vec<Sourced<String>>,
    home: Option<&Path>,
    found: &mut Found,
) -> (Vec<Layer>, Vec<Layer>) {
    let Some(main) = project else {
        return Default::default();
    };
    // The include list is read on its own, so a fault elsewhere in `[general]` does not stop
    // the includes; the layer check reports that fault.
    let named: Vec<Sourced<String>> = main
        .tree
        .at(&["general", "include"])
        .and_then(|n| read(n, "general.include", &Sink::default()))
        .unwrap_or_default();
    let reads_folder = !folder.is_empty();
    let globs = include::Patterns { named, folder };
    let (mut includes, diags, include_globs) = include::resolve(root, file, &globs, home);
    found.include_globs = include_globs;
    found.add(diags);
    if reads_folder {
        found.add_unwritten(root, &mut includes);
    }
    let (mut layers, mut own) = (vec![main], Vec::new());
    let mut targets = BTreeMap::new();
    let mut resources = BTreeMap::new();
    for inc in includes {
        let part = Part::of(root, &inc).filter(|_| reads_folder);
        let (kind, what) = match part {
            Some(Part::Local) => (LayerKind::Local, "a local file of the project's folder"),
            _ => (LayerKind::Include, "an included file"),
        };
        let tree = match part {
            Some(Part::Resource) => read_document(root, &inc, found, yaml_doc::parse),
            Some(Part::Ignored) => read_ignored(root, &inc, found),
            _ => read_toml(root, &inc, found),
        };
        // A half-made migration has files of the new form beside the old ones.
        let new_form =
            |tree: &Node| part == Some(Part::Resource) && tree.at(&["services"]).is_some();
        if tree.as_ref().is_some_and(new_form) {
            continue;
        }
        let tree = tree.and_then(|t| part_root(t, &mut found.faults));
        let tree = match part {
            Some(Part::Boundary) => tree.and_then(|tree| {
                boundary_file::placed(&shown(root, &inc), tree, &mut targets, found)
            }),
            _ => tree,
        };
        let Some(mut tree) = tree else {
            continue;
        };
        if part == Some(Part::Resource) {
            match resource_layer(root, &inc, tree, &mut resources) {
                Ok(layer) => layers.push(layer),
                Err(error) => found.faults.push(*error),
            }
            continue;
        }
        migrate::normalize_layer(&mut tree, &kind, found);
        roles::enforce(&mut tree, &kind, what, found);
        match part {
            Some(Part::Local) => {
                roles::enforce_folder(&mut tree, what, found);
                own.push(file_layer(kind, &inc, tree));
                continue;
            }
            Some(Part::Skips) => super::folder::only_skips(&mut tree, found),
            Some(Part::Boundary | Part::Resource | Part::Ignored) | None => {}
        }
        layers.push(file_layer(kind, &inc, tree));
    }
    (layers, own)
}

/// The lines of `.fastignore` as the project's ignore list, each glob with the place of its
/// line. A line that cannot be kept is refused, because leaving it out would count its files.
pub(super) fn read_ignored(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    if found.given(file).is_none()
        && let Err(e) = fastgate_base::fs::inspect::regular(root, Path::new(super::FASTIGNORE))
    {
        found.faults.push(unreadable(file, &e));
        return None;
    }
    let text = found.read_file(file)?;
    let shown = shown(root, file);
    let mut items = Vec::new();
    for (line, number) in text.lines().zip(1..) {
        let source = Source::File {
            file: shown.clone(),
            line: number,
            column: 1,
        };
        if !line.starts_with('#') && !line.trim().is_empty() {
            let mut node = Node::new(Value::String(line.to_owned()), source);
            node.local_index = Some(items.len());
            items.push(node);
        }
    }
    let top = Source::File {
        file: shown,
        line: 1,
        column: 1,
    };
    let mut tree = Node::new(Value::Table(Default::default()), top.clone());
    let list = Node::new(Value::Array(items), top.clone());
    let entry = Entry {
        key_source: top,
        node: list,
    };
    tree.put(&["ignore"], entry);
    Some(tree)
}

fn read_document(
    root: &Path,
    file: &Path,
    found: &mut Found,
    parse: fn(&str, &Path) -> fastgate_diag::Result<Node>,
) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    let text = found.read_file(file)?;
    found.keep(parse(&text, &shown(root, file)).map_err(|d| vec![*d]))
}

fn file_layer(kind: LayerKind, file: &Path, tree: Node) -> Layer {
    Layer {
        kind,
        file: Some(file.to_path_buf()),
        tree,
    }
}

/// A part's top value, an include's or the extra JSON's, must be a table, checked before any
/// merge, because anything else would replace the whole config; such a part is left out. A
/// top-level `$schema`, for editors, is dropped; one that is not a string is a fault, and the
/// rest of the part still merges.
fn part_root(mut tree: Node, faults: &mut Vec<Diagnostic>) -> Option<Node> {
    let Value::Table(table) = &mut tree.value else {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            format!(
                "{EXTRA_FILE} must hold one JSON object, not {}",
                tree.value.kind()
            ),
        );
        faults.push(tree.source.place(diag, ""));
        return None;
    };
    if let Some(entry) = table.entries.remove("$schema")
        && !matches!(entry.node.value, Value::String(_))
    {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            "`$schema`: expected a string, the schema's URL or path",
        );
        faults.push(entry.node.source.place(diag, "$schema"));
    }
    Some(tree)
}

/// Reads and parses one TOML file. Sources name it relative to the root when it sits under it.
/// A value the tree cannot hold is recorded in `found` and left out; the rest is kept.
fn read_toml(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    let text = found.read_file(file)?;
    let (node, faults) = found.keep(toml_doc::parse_partial(&text, &shown(root, file)))?;
    found.add(faults);
    Some(node)
}

/// Open without waiting for a FIFO producer, then inspect the descriptor actually read.
pub(in crate::config) fn read_regular(path: &Path) -> io::Result<String> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("a regular configuration file is required"));
    }
    config_text(file)
}

/// The most bytes read from one config file. A config is a few KiB, and a longer file is an error
/// that names it, never a config cut short.
const CONFIG_CAP: usize = 8 << 20;

/// The whole text of the open config `file`: UTF-8 of at most [`CONFIG_CAP`] bytes.
pub(in crate::config) fn config_text(file: impl Read) -> io::Result<String> {
    let bytes = regular::read_from(file, CONFIG_CAP).map_err(|refused| match refused {
        Refused::Failed(error) => error,
        Refused::TooLong => io::Error::other(format!(
            "larger than {} MiB, the most read from one config file",
            CONFIG_CAP >> 20
        )),
        Refused::NotRegular(what) => io::Error::other(format!("{what}, not a regular file")),
    })?;
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(in crate::config) fn shown(root: &Path, file: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return file.to_path_buf();
    }
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}

/// Every physical config file may play only one role, including when two names are hard links.
pub(super) fn check_roles(layers: &[Layer], found: &mut Found) {
    use std::collections::BTreeMap;

    let mut seen = BTreeMap::new();
    // A file whose text is given in place of the disk's may not be written yet; then it has no
    // identity, and it plays only the role it is given.
    for file in layers.iter().filter_map(|layer| layer.file.as_deref()) {
        if found.given(file).is_some() && !file.exists() {
            continue;
        }
        let Some(identity) = found.keep(
            fastgate_base::fs::file::id_following(file)
                .map_err(|error| vec![unreadable(file, &error)]),
        ) else {
            continue;
        };
        if let Some(other) = seen.insert(identity, file) {
            let diagnostic = Diagnostic::error(
                &codes::config::MULTIPLE_FILE_ROLES,
                format!(
                    "{} and {} name the same file",
                    other.display(),
                    file.display()
                ),
            )
            .at(fastgate_diag::Location::file(file));
            found.faults.push(diagnostic);
        }
    }
}

fn resource_layer(
    root: &Path,
    file: &Path,
    tree: Node,
    seen: &mut BTreeMap<String, PathBuf>,
) -> fastgate_diag::Result<Layer> {
    let path = shown(root, file);
    let name = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| {
        Diagnostic::error(
            &codes::config::BAD_NAME,
            format!("invalid resource name {}", path.display()),
        )
        .boxed()
    })?;
    if let Some(other) = seen.insert(name.to_owned(), path.clone()) {
        let error = Diagnostic::error(
            &codes::config::BAD_NAME,
            format!(
                "duplicate resource `{name}` in {} and {}",
                other.display(),
                path.display()
            ),
        );
        return Err(tree.source.place(error, name).boxed());
    }
    let mut placed = Node::empty_table();
    placed.put(
        &["resource", name],
        Entry {
            key_source: tree.source.clone(),
            node: tree,
        },
    );
    Ok(file_layer(LayerKind::Include, file, placed))
}
