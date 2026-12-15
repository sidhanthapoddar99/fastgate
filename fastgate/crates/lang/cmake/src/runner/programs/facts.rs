//! The facts of each test's program, as its key holds them.

use super::super::call::Place;
use super::loader;
use crate::changes::walk;
use crate::sharing::link::elf;
use crate::sharing::store::{clock, index::Index};
use fastgate_reuse::program::{self, Facts, Hash};
use fastgate_reuse::table::{Language, Section, Table};
use fastgate_run::CaseId;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The files of a build folder that are CMake's own, not a test's input.
const CMAKE_FILES: [&str; 9] = [
    "CTestTestfile.cmake",
    "cmake_install.cmake",
    "Makefile",
    "build.ninja",
    ".ninja_deps",
    ".ninja_log",
    "CMakeCache.txt",
    "compile_commands.json",
    "install_manifest.txt",
];
/// The folders whose files are CMake's own or Git's: objects, CTest's logs and the history.
const CMAKE_FOLDERS: [&str; 3] = ["CMakeFiles", "Testing", ".git"];

/// The facts of each test of `ids`, or why it can keep no pass. `None` when the project's reads
/// table has no `[cmake]` section or cannot be read, so no test can. `dir` is the folder of the
/// kept passes, which holds the index of hashed files too.
pub(super) fn gather(place: &Place<'_>, dir: &Path, ids: &[CaseId]) -> Option<Gathered> {
    let root = place.ctx.root;
    let table = Table::load(root).ok()??;
    let section = table.section(Language::Cmake)?;
    std::fs::create_dir_all(dir).ok()?;
    let moment = clock::now(dir).ok()?;
    let index = RefCell::new(Index::load(dir));
    let hash = |path: &Path| {
        index
            .borrow_mut()
            .hash(path, moment)
            .ok()
            .map(|(hash, _)| hash)
    };
    let checkout = Checkout::of(root)?;
    let gathered = Gathering {
        place,
        section,
        checkout: &checkout,
        hash: &hash,
        folders: RefCell::new(BTreeMap::new()),
    };
    let mut found: BTreeMap<CaseId, Result<Facts, String>> = BTreeMap::new();
    let (mut started, mut unnamed) = (Vec::new(), BTreeSet::new());
    for id in ids {
        match gathered.facts(id) {
            Ok((facts, start)) => {
                if facts.named.is_empty() {
                    unnamed.extend(
                        start
                            .program
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_owned),
                    );
                }
                found.insert(id.clone(), Ok(facts));
                started.push((id.clone(), start));
            }
            Err(why) => {
                found.insert(id.clone(), Err(why));
            }
        }
    }
    let loads = loader::loads(place, &started);
    for (id, start) in started {
        let Some(Ok(facts)) = found.get_mut(&id) else {
            continue;
        };
        let libraries = loads.get(&start.program).cloned();
        let libraries =
            libraries.unwrap_or_else(|| Err("the loader said nothing of it".to_owned()));
        match libraries.and_then(|paths| gathered.libraries(&paths)) {
            Ok(libraries) => facts.loads = libraries,
            Err(why) => {
                found.insert(id, Err(why));
            }
        }
    }
    index.borrow().keep(dir);
    Some(Gathered { found, unnamed })
}

/// The facts of each test, or why it can keep no pass, and the names of the programs whose
/// command and variables name no file.
pub(super) struct Gathered {
    pub found: BTreeMap<CaseId, Result<Facts, String>>,
    pub unnamed: BTreeSet<String>,
}

/// How the system's loader starts one program: with which loader and which variables.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Start {
    pub interpreter: String,
    pub env: Vec<String>,
    pub program: PathBuf,
}

/// Every file and every link of the checkout, relative, with `/` between parts.
struct Checkout {
    files: Vec<String>,
    links: Vec<String>,
}

impl Checkout {
    fn of(root: &Path) -> Option<Self> {
        let mut checkout = Self {
            files: Vec::new(),
            links: Vec::new(),
        };
        walk(root, &mut |path, meta| {
            let Some(relative) = slashed(path.strip_prefix(root).unwrap_or(&path)) else {
                return;
            };
            match meta.file_type().is_symlink() {
                true => checkout.links.push(relative),
                false => checkout.files.push(relative),
            }
        })
        .ok()?;
        Some(checkout)
    }
}

struct Gathering<'a> {
    place: &'a Place<'a>,
    section: &'a Section,
    checkout: &'a Checkout,
    hash: program::Hasher<'a>,
    /// The digest of each working folder, which every test in it shares.
    folders: RefCell<BTreeMap<PathBuf, Result<Hash, String>>>,
}

impl Gathering<'_> {
    /// The facts of one test, but for the libraries its program loads, and how the loader starts it.
    fn facts(&self, id: &CaseId) -> Result<(Facts, Start), String> {
        let (tests, dir) = (self.place.tests, &self.place.built.dir);
        let program = tests
            .program(id, dir)
            .ok_or("its command starts no program the build made")?;
        if !tests.stands_alone(id) {
            return Err("it shares a fixture or an order with other tests".to_owned());
        }
        let env = tests
            .environment(id)
            .ok_or("CTest changes its variables in a way no word says")?;
        let bytes =
            std::fs::read(program).map_err(|why| format!("its program cannot be read: {why}"))?;
        let interpreter =
            elf::interpreter(&bytes)?.ok_or("its program is not one the system's loader starts")?;
        let name = program
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("its program's name is no text")?;
        let files = (&self.checkout.files[..], &self.checkout.links[..]);
        let reads = program::checkout(self.section, name, self.place.ctx.root, files, self.hash);
        let reads = reads.ok_or("no entry of the reads table vouches for it")??;
        let folder = tests.folder(id).ok_or("CTest names no folder it runs in")?;
        let facts = Facts {
            program: (self.hash)(program).ok_or("its program cannot be read")?,
            loads: Vec::new(),
            folder: self.folder(&folder)?,
            named: self.named(id, &folder, &env),
            reads,
            definition: self.definition(id, &folder)?,
        };
        let start = Start {
            interpreter,
            env,
            program: program.to_owned(),
        };
        Ok((facts, start))
    }

    /// The digest of a working folder inside the build or the checkout, without CMake's files and
    /// the programs of the tests, which have keys of their own.
    fn folder(&self, folder: &Path) -> Result<Hash, String> {
        if let Some(known) = self.folders.borrow().get(folder) {
            return known.clone();
        }
        let digest = match self.relative(folder) {
            None => Err("it runs in a folder outside the build and the checkout".to_owned()),
            Some(_) => {
                let programs = self.place.tests.programs(&self.place.built.dir);
                let programs: Vec<String> = programs
                    .iter()
                    .filter_map(|path| path.strip_prefix(folder).ok().and_then(slashed))
                    .collect();
                let skip = |path: &str| cmake_own(path) || programs.iter().any(|it| it == path);
                program::folder(folder, &skip, self.hash)
            }
        };
        self.folders
            .borrow_mut()
            .insert(folder.to_owned(), digest.clone());
        digest
    }

    /// Each word of the command after its program, and each value of its variables, that names a
    /// path in the build or the checkout: what is there, by content.
    fn named(&self, id: &CaseId, folder: &Path, env: &[String]) -> Vec<(String, Option<Hash>)> {
        let values = env
            .iter()
            .filter_map(|word| word.split_once('=').map(|(_, value)| value));
        let values = values.flat_map(|value| value.split([':', ';']));
        let words = self
            .place
            .tests
            .arguments(id)
            .iter()
            .map(String::as_str)
            .chain(values);
        let mut named = Vec::new();
        for word in words.filter(|word| !word.is_empty()) {
            let path = folder.join(word);
            let Some(relative) = self.relative(&path) else {
                continue;
            };
            let there = std::fs::metadata(&path).ok();
            if there.is_none() && !Path::new(word).is_absolute() {
                // A word that names nothing from the folder is no path, such as a flag.
                continue;
            }
            let digest = match there {
                Some(meta) if meta.is_dir() => program::folder(&path, &cmake_own, self.hash).ok(),
                Some(_) => (self.hash)(&path),
                None => None,
            };
            named.push((relative, digest));
        }
        named
    }

    /// The words that say how the test runs: its command and properties as CTest lists them, its
    /// folder, CMake's version and the target's settings.
    fn definition(&self, id: &CaseId, folder: &Path) -> Result<Vec<String>, String> {
        let Place {
            ctx, built, tests, ..
        } = *self.place;
        let link = built.dir.with_file_name(crate::sharing::paths::LINK);
        let places = [built.dir.as_path(), ctx.root, &link];
        let test = tests
            .definition(id, places)
            .ok_or("CTest does not list it")?;
        let settled = ctx
            .programs
            .map(|programs| programs.settled.clone())
            .unwrap_or_default();
        let folder = self.relative(folder).unwrap_or_default();
        Ok(vec![test, folder, built.version.clone(), settled])
    }

    /// Each library the loader found, by where it lies and by its bytes.
    fn libraries(&self, paths: &[PathBuf]) -> Result<Vec<(String, Hash)>, String> {
        let mut libraries = Vec::new();
        for path in paths {
            let digest =
                (self.hash)(path).ok_or_else(|| format!("{} cannot be read", path.display()))?;
            let name = self
                .relative(path)
                .unwrap_or_else(|| path.display().to_string());
            libraries.push((name, digest));
        }
        Ok(libraries)
    }

    /// `path` from the build folder or the checkout, `None` for a path in neither.
    fn relative(&self, path: &Path) -> Option<String> {
        let (dir, root) = (&self.place.built.dir, self.place.ctx.root);
        if let Ok(rest) = path.strip_prefix(dir) {
            return Some(format!("<build>/{}", slashed(rest)?));
        }
        let rest = path.strip_prefix(root).ok()?;
        Some(format!("<checkout>/{}", slashed(rest)?))
    }
}

/// Whether a path, relative with `/`, is CMake's or Git's own.
pub(super) fn cmake_own(path: &str) -> bool {
    let mut parts = path.split('/');
    let last = path.rsplit('/').next().unwrap_or(path);
    parts.any(|part| CMAKE_FOLDERS.contains(&part)) || CMAKE_FILES.contains(&last)
}

fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    parts.map(|parts| parts.join("/"))
}
