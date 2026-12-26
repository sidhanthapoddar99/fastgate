//! The facts of each test's program, as its key holds them.

use super::super::call::Place;
use super::super::leftovers::{Before, Notes};
use super::artifacts::{self, BuildArtifacts};
use super::bytes::ByteScanner;
use super::places::{Places, Spot};
use super::{loader, named};
use crate::build::{self, Generated};
use crate::folder::HASHES;
use crate::sharing::link::elf;
use crate::sharing::paths::LINK;
use crate::sharing::store::{clock, index::Index};
use fastgate_base::path::canonical;
use fastgate_reuse::program::{self, DataReads, Facts, Hash};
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

/// Per-run build analysis reused between `decide` and `settle` so rules and build artifacts are
/// parsed once per run and the set of unloaded shared libraries stays fixed across both passes.
pub(super) struct Context {
    generated: Generated,
    artifacts: BuildArtifacts,
    unloaded_libs: Option<Vec<String>>,
    leftover_notes: Notes,
    active_leftovers: BTreeSet<String>,
}

impl Context {
    /// Parses custom commands, scans build-folder ELF artifacts, and loads leftover notes once per
    /// run.
    pub(super) fn of(place: &Place<'_>) -> Self {
        let root = place.ctx.root;
        let real_root = canonical(root).unwrap_or_else(|_| root.to_path_buf());
        let link = place.built.dir.with_file_name(LINK);
        let roots = [root, real_root.as_path(), link.as_path()];
        let generated = build::generated(&place.built.dir, &place.built.made, &roots);
        let test_programs = place.tests.programs(&place.built.dir);
        let artifacts = artifacts::scan(&place.built.dir, &test_programs);
        let leftover_notes = Notes::load(&place.built.dir);
        let active_leftovers = leftover_notes.skipped().clone();
        Self {
            generated,
            artifacts,
            unloaded_libs: None,
            leftover_notes,
            active_leftovers,
        }
    }

    /// Updates and saves `leftovers.json` after CTest finishes, switching `active_leftovers` to
    /// the post-run leftover set so `settle` skips files created during this run too.
    pub(super) fn finish_leftovers(&mut self, before: &Before) {
        self.active_leftovers = self.leftover_notes.finish(before);
    }
}

/// The facts of each test of `ids`, or why it can keep no pass. `None` when the build could not
/// name all compiled inputs or the target has no complete counted file set, so all tests run.
/// `sources` are generated files in the build folder whose content the programs already hold.
pub(super) fn gather(
    place: &Place<'_>,
    ids: &[CaseId],
    sources: &BTreeSet<PathBuf>,
    ctx: &mut Context,
) -> Option<Gathered> {
    let programs = place.ctx.programs?;
    if place.built.compiled.refusal.is_some() {
        return None;
    }
    let counted = programs.counted.as_deref()?;
    let built = built_files(place, counted, &ctx.generated.built)?;
    let readers = reader_entries(place);
    let hash_dir = place.built.dir.with_file_name(HASHES);
    std::fs::create_dir_all(&hash_dir).ok()?;
    let moment = clock::now(&hash_dir).ok()?;
    let mut index = Index::load(&hash_dir);
    index.learn(&programs_of(place, ids), moment, place.width as usize);
    let index = RefCell::new(index);
    let hash = |path: &Path| {
        index
            .borrow_mut()
            .hash(path, moment)
            .ok()
            .map(|(hash, _)| hash)
    };
    let places = Places::new(&place.built.dir, place.ctx.root).ok()?;
    let real_build = canonical(&place.built.dir).unwrap_or_else(|_| place.built.dir.clone());
    let gathered = Gathering {
        place,
        places,
        real_build,
        leftovers: &ctx.active_leftovers,
        hash: &hash,
        sources,
        folders: RefCell::new(BTreeMap::new()),
        listed: RefCell::new(BTreeMap::new()),
    };
    let (mut found, started) = collect_facts(&gathered, ids);
    let loaded = attach_libraries(place, &gathered, &mut found, &started);
    let is_decide = ctx.unloaded_libs.is_none();
    let unloaded = ctx.unloaded_libs.get_or_insert_with(|| {
        artifacts::unloaded_libs(&ctx.artifacts.shared_libs, &place.built.dir, &loaded)
    });
    let mut extra = Vec::with_capacity(ctx.generated.outputs.len() + unloaded.len());
    for rel in ctx.generated.outputs.iter().chain(unloaded.iter()) {
        let digest = hash(&place.built.dir.join(rel))?;
        extra.push((format!("<build>/{rel}"), digest));
    }
    let mut reads = DataReads::build(counted, &built, &readers)
        .ok()?
        .with_extra(extra);
    attach_byte_names(
        place, &hash_dir, counted, ctx, &hash, &started, &mut found, &mut reads,
    );
    for (id, facts) in &mut found {
        if let Ok(facts) = facts
            && let Some(test_name) = place.tests.test_name(id)
        {
            facts.reads = reads.digest_for(test_name);
        }
    }
    if is_decide {
        programs.set_data_reads(reads);
    }
    // A lost record costs a hash later, never an answer.
    let _ = index.borrow().keep(&hash_dir);
    let folders = gathered.listed.into_inner();
    Some(Gathered { found, folders })
}

/// The program of each test of `ids`, once each.
fn programs_of<'a>(place: &Place<'a>, ids: &[CaseId]) -> Vec<&'a Path> {
    let program = |id| place.tests.program(id, &place.built.dir);
    let programs: BTreeSet<&Path> = ids.iter().filter_map(program).collect();
    programs.into_iter().collect()
}

/// The facts found for each test, or why it can keep no pass.
pub(super) type Found = BTreeMap<CaseId, Result<Facts, String>>;

fn collect_facts(gathered: &Gathering<'_>, ids: &[CaseId]) -> (Found, Vec<(CaseId, Start)>) {
    let mut found = BTreeMap::new();
    let mut started = Vec::new();
    for id in ids {
        match gathered.facts(id) {
            Ok((facts, start)) => {
                found.insert(id.clone(), Ok(facts));
                started.push((id.clone(), start));
            }
            Err(why) => {
                found.insert(id.clone(), Err(why));
            }
        }
    }
    (found, started)
}

fn attach_libraries(
    place: &Place<'_>,
    gathered: &Gathering<'_>,
    found: &mut Found,
    started: &[(CaseId, Start)],
) -> BTreeSet<PathBuf> {
    let starts: Vec<Start> = started.iter().map(|(_, start)| start.clone()).collect();
    let loads = loader::loads(place, &starts);
    let mut all_loaded = BTreeSet::new();
    for (id, start) in started {
        let Some(Ok(facts)) = found.get_mut(id) else {
            continue;
        };
        let libraries = loads
            .get(start)
            .cloned()
            .unwrap_or_else(|| Err("the loader said nothing of it".to_owned()));
        match libraries.and_then(|paths| {
            for path in &paths {
                all_loaded.insert(canonical(path).unwrap_or_else(|_| path.clone()));
            }
            gathered.libraries(&paths)
        }) {
            Ok(libraries) => facts.loads = libraries,
            Err(why) => {
                found.insert(id.clone(), Err(why));
            }
        }
    }
    all_loaded
}

#[expect(clippy::too_many_arguments)]
fn attach_byte_names(
    place: &Place<'_>,
    hash_dir: &Path,
    counted: &BTreeMap<String, Hash>,
    ctx: &Context,
    hash: &dyn Fn(&Path) -> Option<Hash>,
    started: &[(CaseId, Start)],
    found: &mut Found,
    reads: &mut DataReads,
) {
    let checkout_candidates = ctx
        .generated
        .built
        .iter()
        .filter(|rel| !reads.is_claimed(rel))
        .cloned();
    let scanner = ByteScanner::new(hash_dir, checkout_candidates, &ctx.artifacts.helper_exes);
    let programs = started.iter().filter_map(|(id, start)| {
        let facts = found.get(id)?.as_ref().ok()?;
        Some((facts.program, start.program.as_path()))
    });
    scanner.look(programs, place.width as usize);
    for (id, _) in started {
        let Some(slot) = found.get_mut(id) else {
            continue;
        };
        let Ok(facts) = slot else {
            continue;
        };
        let Some((matched_checkout, matched_exes)) = scanner.matched(facts.program) else {
            *slot = Err("its program cannot be read".to_owned());
            continue;
        };
        if let Some(test_name) = place.tests.test_name(id) {
            for rel in matched_checkout {
                if let Some(&digest) = counted.get(&rel) {
                    reads.add_test_file(test_name, rel, digest);
                }
            }
        }
        let mut missing = None;
        for rel in matched_exes {
            let full = place.built.dir.join(&rel);
            match hash(&full) {
                Some(digest) => facts.named.push((format!("<build>/{rel}"), Some(digest))),
                None => {
                    missing = Some(format!("{} cannot be read", full.display()));
                    break;
                }
            }
        }
        if let Some(why) = missing {
            *slot = Err(why);
        } else {
            facts.named.sort();
            facts.named.dedup();
        }
    }
    scanner.save(hash_dir);
}

/// Project-relative slash paths of every file the build read that counts through what is built
/// from it: files compilers actually read, checkout inputs of taken generator commands, CMake's
/// own files (`CMakeLists.txt`, `*.cmake`), and globs declared in `configure.reads`. Files that
/// only the configure step read (e.g. `configure_file` data copies) stay in common reads.
fn built_files(
    place: &Place<'_>,
    counted: &BTreeMap<String, Hash>,
    generated_built: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    let root = place.ctx.root;
    let real_root = canonical(root).unwrap_or_else(|_| root.to_path_buf());
    let link = place.built.dir.with_file_name(LINK);
    let prefixes = [root, real_root.as_path(), link.as_path()];
    let mut built = generated_built.clone();
    for path in &place.built.compiler_read {
        let stripped = prefixes
            .iter()
            .find_map(|prefix| path.strip_prefix(prefix).ok());
        if let Some(rel) = stripped.and_then(slashed) {
            built.insert(rel);
        }
    }
    for path in counted.keys() {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name == "CMakeLists.txt" || path.ends_with(".cmake") {
            built.insert(path.clone());
        }
    }
    for glob in place.project.configure_reads {
        let matcher = fastgate_base::glob::path(glob).ok()?.compile_matcher();
        for path in counted.keys() {
            if matcher.is_match(path) {
                built.insert(path.clone());
            }
        }
    }
    Some(built)
}

fn reader_entries(place: &Place<'_>) -> Vec<(String, Vec<String>)> {
    let Some(readers) = place.project.data_readers else {
        return Vec::new();
    };
    readers
        .entries()
        .map(|(glob, list)| {
            let names = list.iter().map(|reader| reader.test.clone()).collect();
            (glob.glob.clone(), names)
        })
        .collect()
}

/// The facts of each test, or why it can keep no pass.
pub(super) struct Gathered {
    pub found: Found,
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

struct Gathering<'a> {
    place: &'a Place<'a>,
    places: Places,
    real_build: PathBuf,
    leftovers: &'a BTreeSet<String>,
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
        let _ = tests.test_name(id).ok_or("CTest does not list it")?;
        let folder = tests.folder(id).ok_or("CTest names no folder it runs in")?;
        let required = tests.required(id);
        let words = named::candidates(tests.arguments(id), &env, &required);
        let facts = Facts {
            program: (self.hash)(program).ok_or("its program cannot be read")?,
            loads: Vec::new(),
            folder: self.folder(&folder)?,
            named: named::named(&self.places, &folder, &words, self.hash)?,
            reads: Hash::default(),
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
    /// the programs of the tests, which have keys of their own. Of a generated compiled source
    /// only the name counts.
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
                let real_folder = canonical(folder).unwrap_or_else(|_| folder.to_path_buf());
                let in_build = real_folder
                    .strip_prefix(&self.real_build)
                    .ok()
                    .and_then(slashed);
                let skip = |path: &str| {
                    if cmake_own(path) || programs.iter().any(|it| it == path) {
                        return true;
                    }
                    let Some(prefix) = &in_build else {
                        return false;
                    };
                    if prefix.is_empty() {
                        self.leftovers.contains(path)
                    } else {
                        self.leftovers.contains(&format!("{prefix}/{path}"))
                    }
                };
                let hash = |path: &Path| match self.sources.contains(path) {
                    true => Some(Hash::default()),
                    false => (self.hash)(path),
                };
                program::files(folder, &skip, &hash).map(|files| {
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
        let link = built.dir.with_file_name(LINK);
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
