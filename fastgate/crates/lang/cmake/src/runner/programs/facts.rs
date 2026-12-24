//! The facts of each test's program, as its key holds them.

use super::super::call::Place;
use super::places::{Places, Spot};
use super::{loader, named};
use crate::changes::walk;
use crate::sharing::link::elf;
use crate::sharing::store::{clock, index::Index};
use fastgate_reuse::program::{self, Facts, Hash};
use fastgate_reuse::table::{Language, Table};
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
/// How much of a program is read for its headers first.
const HEAD: u64 = 16 << 10;
/// The folders whose files are CMake's own or Git's: objects, CTest's logs and the history.
const CMAKE_FOLDERS: [&str; 3] = ["CMakeFiles", "Testing", ".git"];

/// The facts of each test of `ids`, or why it can keep no pass. `None` when the project's reads
/// table has no `[cmake]` section or cannot be read, so no test can. `dir` is the folder of the
/// kept passes, which holds the index of hashed files too.
/// `sources` are the files whose content the bytes of the programs already hold.
pub(super) fn gather(
    place: &Place<'_>,
    dir: &Path,
    ids: &[CaseId],
    sources: &BTreeSet<PathBuf>,
) -> Option<Gathered> {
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
    let places = Places::new(&place.built.dir, root).ok()?;
    let watched = place.ctx.programs.into_iter();
    let watched = watched.flat_map(|programs| &programs.watched);
    let watched = watched.filter_map(|entry| slashed(entry.strip_prefix(root).ok()?));
    let watched = watched.collect();
    let gathered = Gathering {
        place,
        places,
        reads: program::Reads::new(section, root, (&checkout.files, &checkout.links), &hash)
            .beside(watched),
        hash: &hash,
        sources,
        folders: RefCell::new(BTreeMap::new()),
        listed: RefCell::new(BTreeMap::new()),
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
    let starts: Vec<Start> = started.iter().map(|(_, start)| start.clone()).collect();
    let loads = loader::loads(place, &starts);
    for (id, start) in started {
        let Some(Ok(facts)) = found.get_mut(&id) else {
            continue;
        };
        let libraries = loads.get(&start).cloned();
        let libraries =
            libraries.unwrap_or_else(|| Err("the loader said nothing of it".to_owned()));
        match libraries.and_then(|paths| gathered.libraries(&paths)) {
            Ok(libraries) => facts.loads = libraries,
            Err(why) => {
                found.insert(id, Err(why));
            }
        }
    }
    // A lost record costs a hash later, never an answer.
    let _ = index.borrow().keep(dir);
    let folders = gathered.listed.into_inner();
    Some(Gathered {
        found,
        unnamed,
        folders,
    })
}

/// The facts of each test, or why it can keep no pass, and the names of the programs whose
/// command and variables name no file.
pub(super) struct Gathered {
    pub found: BTreeMap<CaseId, Result<Facts, String>>,
    pub unnamed: BTreeSet<String>,
    /// The files of each working folder that a key holds, by the folder's name.
    pub folders: BTreeMap<String, program::Files>,
}

/// How the system's loader starts one program: with which loader, which variables and in which
/// folder.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Start {
    pub interpreter: String,
    pub env: Vec<String>,
    pub folder: PathBuf,
    pub program: PathBuf,
}

/// Every file and every link of the checkout, relative, with `/` between parts.
struct Checkout {
    files: Vec<String>,
    links: Vec<String>,
}

impl Checkout {
    /// `None` when a name is not text, which no entry can name, so no pass may rest on the names.
    fn of(root: &Path) -> Option<Self> {
        let mut checkout = Self {
            files: Vec::new(),
            links: Vec::new(),
        };
        let mut sure = true;
        walk(root, &mut |path, meta| {
            let Some(relative) = slashed(path.strip_prefix(root).unwrap_or(&path)) else {
                sure = false;
                return;
            };
            match meta.file_type().is_symlink() {
                true => checkout.links.push(relative),
                false => checkout.files.push(relative),
            }
        })
        .ok()?;
        sure.then_some(checkout)
    }
}

struct Gathering<'a> {
    place: &'a Place<'a>,
    places: Places,
    /// What each program reads in the checkout, as the reads table promises it.
    reads: program::Reads<'a>,
    hash: program::Hasher<'a>,
    sources: &'a BTreeSet<PathBuf>,
    /// The digest of each working folder, which every test in it shares.
    folders: RefCell<BTreeMap<PathBuf, Result<Hash, String>>>,
    /// The files of each working folder that could be told, by its name.
    listed: RefCell<BTreeMap<String, program::Files>>,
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
        if !tests.named_once(id) {
            return Err(
                "another test has its name, which CTest's report cannot tell apart".to_owned(),
            );
        }
        let env = tests
            .environment(id)
            .filter(|env| {
                env.iter()
                    .all(|word| word.contains('=') && !word.starts_with('-'))
            })
            .ok_or("CTest changes its variables in a way no `NAME=value` word says")?;
        let interpreter =
            interpreter(program)?.ok_or("its program is not one the system's loader starts")?;
        let name = program
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("its program's name is no text")?;
        let reads = self.reads.of(name);
        let reads = reads.ok_or("no entry of the reads table vouches for it")??;
        let folder = tests.folder(id).ok_or("CTest names no folder it runs in")?;
        let required = tests.required(id);
        let words = named::candidates(tests.arguments(id), &env, &required);
        let facts = Facts {
            program: (self.hash)(program).ok_or("its program cannot be read")?,
            loads: Vec::new(),
            folder: self.folder(&folder)?,
            named: named::named(&self.places, &folder, &words, self.hash)?,
            reads,
            definition: self.definition(id, &folder)?,
        };
        let start = Start {
            interpreter,
            env,
            folder,
            program: program.to_owned(),
        };
        Ok((facts, start))
    }

    /// The digest of a working folder inside the build or the checkout, without CMake's files and
    /// the programs of the tests, which have keys of their own. Of a compiled source only the name
    /// counts.
    fn folder(&self, folder: &Path) -> Result<Hash, String> {
        if let Some(known) = self.folders.borrow().get(folder) {
            return known.clone();
        }
        let digest = match self.places.name(folder) {
            Err(why) => Err(why),
            Ok(Spot::Outside(_)) => {
                Err("it runs in a folder outside the build and the checkout".to_owned())
            }
            Ok(Spot::Inside(name)) => {
                let programs = self.place.tests.programs(&self.place.built.dir);
                let programs: Vec<String> = programs
                    .iter()
                    .filter_map(|path| path.strip_prefix(folder).ok().and_then(slashed))
                    .collect();
                let skip = |path: &str| cmake_own(path) || programs.iter().any(|it| it == path);
                let hash = |path: &Path| match self.sources.contains(path) {
                    true => Some(Hash::default()),
                    false => (self.hash)(path),
                };
                let files = program::files(folder, &skip, &hash);
                files.map(|files| {
                    let digest = files.digest();
                    self.listed.borrow_mut().insert(name, files);
                    digest
                })
            }
        };
        self.folders
            .borrow_mut()
            .insert(folder.to_owned(), digest.clone());
        digest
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
        let folder = self.places.name(folder)?.name();
        Ok(vec![test, folder, built.version.clone(), settled])
    }

    /// Each library the loader found, by where it lies and by its bytes.
    fn libraries(&self, paths: &[PathBuf]) -> Result<Vec<(String, Hash)>, String> {
        let mut libraries = Vec::new();
        for path in paths {
            let digest =
                (self.hash)(path).ok_or_else(|| format!("{} cannot be read", path.display()))?;
            libraries.push((self.places.name(path)?.name(), digest));
        }
        Ok(libraries)
    }
}

/// The loader the program at `path` names, as [`elf::interpreter`] reads it. An ELF file's headers
/// and its loader's name lie near its start, so its first bytes are read; the whole file only when
/// they lie past them, where any reading of the first bytes fails.
pub(super) fn interpreter(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    let cannot = |why: std::io::Error| format!("its program cannot be read: {why}");
    let mut head = Vec::new();
    let file = std::fs::File::open(path).map_err(cannot)?;
    file.take(HEAD).read_to_end(&mut head).map_err(cannot)?;
    if let Ok(found) = elf::interpreter(&head) {
        return Ok(found);
    }
    elf::interpreter(&std::fs::read(path).map_err(cannot)?)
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
