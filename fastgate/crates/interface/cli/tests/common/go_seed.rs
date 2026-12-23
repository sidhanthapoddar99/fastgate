//! Give each Go fixture a build cache that already holds the standard library's compiled packages,
//! so a test compiles only its own code. One seed per toolchain, recipe and [`Library`] is published
//! once under the test build's folder and never written again. A fixture's cache links the seed's
//! outputs and copies its index entries: Go rewrites an index entry in place, but never an output
//! whose hash matches, and the seed's outputs are read-only so a write to one fails loudly.

use super::Sample;
use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::SystemTime,
};

/// The folder that holds the seeds and every fixture home that links one, on one filesystem.
const DISK: &str = env!("CARGO_TARGET_TMPDIR");

/// How the standard library was compiled. Go keys the two apart, so each is a seed with a lock of
/// its own, and a test waits only for the one it builds with.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Library {
    /// With `-trimpath`, as fastgate's Go runner builds unless a project says otherwise.
    Trimmed,
    /// Without it, as a bare `go test` builds.
    Ordinary,
    /// As [`Library::Trimmed`], and with a profile that has no samples. Go keys what it compiles by
    /// what the profile holds, not by its path.
    Profiled,
}

impl Library {
    /// The two that need no setting of a project.
    pub(crate) const ALL: [Self; 2] = [Self::Trimmed, Self::Ordinary];

    pub(crate) fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Trimmed => &["-trimpath"],
            Self::Ordinary => &[],
            Self::Profiled => &["-trimpath", "-pgo=/dev/null"],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Trimmed => "trimmed",
            Self::Ordinary => "ordinary",
            Self::Profiled => "profiled",
        }
    }

    /// Where this toolchain's seed of the library is, once it is published.
    fn seed(self) -> PathBuf {
        static RECIPE: OnceLock<String> = OnceLock::new();
        let recipe = RECIPE.get_or_init(recipe);
        Path::new(DISK).join(format!("go-stdlib-{recipe}-{}", self.name()))
    }
}

/// A sample whose home can link a seed.
pub(crate) fn sample() -> Sample {
    fs::create_dir_all(DISK).expect("the test build's folder");
    Sample::with_home(tempfile::tempdir_in(DISK).expect("Go cache home beside the seed"))
}

/// The Go build cache of the fixture whose home is `home`, which holds the trimmed library. It goes
/// away with the home.
pub(crate) fn cache(home: &Path) -> PathBuf {
    cache_of(home, &[Library::Trimmed])
}

/// [`cache`], which holds `libraries` too.
pub(crate) fn cache_of(home: &Path, libraries: &[Library]) -> PathBuf {
    let cache = home.join("go-cache");
    for library in libraries {
        let filled = home.join(format!("go-cache-{}", library.name()));
        if !filled.exists() {
            fill(&cache, *library);
            fs::write(filled, []).unwrap();
        }
    }
    cache
}

/// Fills [`project_cache`].
pub(crate) fn fill_project(sample: &Sample) {
    fill_private(&project_cache(sample));
}

/// [`fill_project`] with `library` too.
pub(crate) fn fill_project_with(sample: &Sample, library: Library) {
    fill_project(sample);
    fill(&project_cache(sample), library);
}

/// fastgate's own Go cache of the sample's project, which a run uses when no `GOCACHE` is set.
pub(crate) fn project_cache(sample: &Sample) -> PathBuf {
    let git = sample.dir.path().join(".git").canonicalize().unwrap();
    let project = ProjectId::from_git_common_dir(&git);
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .expect("initialise the private Go fixture home");
    home.cache_dir(CacheShare::Go, &project).unwrap().0
}

/// Fills a cache that a test chose itself.
pub(crate) fn fill_private(cache: &Path) {
    fill(cache, Library::Trimmed);
    // Go itself must prove that it opened the cache at this destination.
    assert!(!cache.join("README").exists());
}

/// Fills `cache` from this toolchain's seed, which it holds against a prune while it reads it.
fn fill(cache: &Path, library: Library) {
    let seed = library.seed();
    loop {
        let held = lock(&seed.with_extension("lock"), Hold::Shared);
        if complete(&seed) {
            link_entries(&seed, cache);
            return;
        }
        // Nobody published it yet, or a test build of another version of this file pruned it.
        drop(held);
        publish(&seed, library);
    }
}

/// What the seeds are built from: this file and the toolchain.
fn recipe() -> String {
    fs::create_dir_all(DISK).expect("create the Go fixture artifact folder");
    let home = tempfile::tempdir_in(DISK).expect("a home for go env");
    let tool = go(home.path(), home.path())
        .args([
            "env",
            "GOVERSION",
            "GOROOT",
            "GOOS",
            "GOARCH",
            "CGO_ENABLED",
        ])
        .output()
        .expect("identify the Go fixture toolchain");
    assert!(tool.status.success(), "{}", super::stderr(&tool));
    let recipe = include_bytes!("go_seed.rs").as_slice();
    super::digest(&[recipe, &tool.stdout].concat())
}

/// The file a seed gets last, before it is published: a folder without it is not a seed.
const COMPLETE: &str = "complete";

fn complete(seed: &Path) -> bool {
    seed.join(COMPLETE).is_file()
}

/// Builds and runs one empty test, so the seed holds what every `go test` compiles beside its own
/// package, the test main's packages included. Then removes the seeds of other versions of this
/// file, so a test build keeps one seed of each library and not one per edit.
fn publish(seed: &Path, library: Library) {
    let _lock = lock(&seed.with_extension("lock"), Hold::Exclusive);
    if complete(seed) {
        return;
    }
    let root = seed.parent().expect("the seed's folder");
    if seed.exists() {
        discard(root, seed);
    }
    let staging = tempfile::tempdir_in(root).expect("stage the Go stdlib cache");
    let cache = staging.path().join("cache");
    let module = staging.path().join("module");
    fs::create_dir(&cache).unwrap();
    fs::create_dir(&module).unwrap();
    fs::write(
        module.join("go.mod"),
        "module example.test/seed\n\ngo 1.24\n",
    )
    .unwrap();
    fs::write(
        module.join("seed_test.go"),
        "package seed\nimport \"testing\"\nfunc TestSeed(t *testing.T) {}\n",
    )
    .unwrap();
    let out = go(staging.path(), &cache)
        .current_dir(&module)
        .args(["test", "-p=2", "-count=1"])
        .args(library.flags())
        .arg(".")
        .output()
        .expect("compile the Go stdlib fixture");
    assert!(out.status.success(), "{}", super::stderr(&out));
    for (path, output) in entries(&cache) {
        if output {
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&path, permissions).unwrap();
        }
    }
    fs::write(cache.join(COMPLETE), []).unwrap();
    fs::rename(&cache, seed).expect("publish the completed Go stdlib cache");
    prune(root, seed);
}

/// Removes the seeds of every other recipe than that of `kept` that no test is reading, holding a
/// seed's lock until it is gone. Its lock file stays, because a test that waits on it may hold it
/// open.
fn prune(root: &Path, kept: &Path) {
    // The name without its library.
    let recipe = |path: &Path| Some(path.to_str()?.rsplit_once('-')?.0.to_owned());
    for entry in fs::read_dir(root).expect("list the Go fixture artifact folder") {
        let path = entry.unwrap().path();
        let other = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("go-stdlib-") && !name.ends_with(".lock"));
        if !other || recipe(&path) == recipe(kept) || !path.is_dir() {
            continue;
        }
        discard_unread(root, &path);
    }
}

/// Removes the seed at `path`, unless a test reads it. The other library's publisher prunes too, so
/// the seed can be gone by the time its lock comes.
fn discard_unread(root: &Path, path: &Path) {
    let lock = path.with_extension("lock");
    let Ok(held) = File::options().create(true).append(true).open(lock) else {
        return;
    };
    if held.try_lock().is_ok() && path.is_dir() {
        discard(root, path);
    }
}

/// Moves `path` out of its name in one step, then removes it, so no reader meets it half removed.
/// A removal cut short leaves a temporary folder, never a seed.
fn discard(root: &Path, path: &Path) {
    let trash = tempfile::tempdir_in(root).expect("a folder to discard the seed into");
    fs::rename(path, trash.path().join("seed")).expect("move the seed out of its name");
}

/// `go` with its home, temporary files and settings in `home`, and its build cache in `cache`.
pub(crate) fn go(home: &Path, cache: &Path) -> Command {
    let mut command = Command::new("go");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("GOPATH", home.join("gopath"))
        .env("GOCACHE", cache)
        .env("GOENV", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .current_dir(home);
    command
}

#[derive(Clone, Copy)]
enum Hold {
    Shared,
    Exclusive,
}

fn lock(path: &Path, hold: Hold) -> File {
    let file = File::options()
        .create(true)
        .append(true)
        .open(path)
        .expect("open the Go fixture cache lock");
    match hold {
        Hold::Shared => file.lock_shared(),
        Hold::Exclusive => file.lock(),
    }
    .expect("lock the Go fixture cache");
    file
}

/// Every file in the cache's hash buckets, and whether it is an output, which Go never rewrites.
pub(crate) fn entries(cache: &Path) -> Vec<(PathBuf, bool)> {
    let mut found = Vec::new();
    for bucket in fs::read_dir(cache).expect("read the Go stdlib cache") {
        let bucket = bucket.unwrap();
        let name = bucket.file_name();
        let name_bytes = name.as_encoded_bytes();
        if name_bytes.len() != 2 || !name_bytes.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        for entry in fs::read_dir(bucket.path()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                let output = entry.file_name().as_encoded_bytes().ends_with(b"-d");
                found.push((entry.path(), output));
            }
        }
    }
    found
}

/// How many packages Go compiled into `cache` itself: the archives there that link no seed's.
pub(crate) fn compiled_in(cache: &Path) -> usize {
    let outputs = entries(cache).into_iter().filter(|(_, output)| *output);
    let own = outputs.filter(|(path, _)| fs::metadata(path).unwrap().nlink() == 1);
    let archives = own.filter(|(path, _)| {
        let mut head = Vec::new();
        let file = File::open(path).unwrap();
        file.take(7).read_to_end(&mut head).unwrap();
        head == b"!<arch>"
    });
    archives.count()
}

/// Fills `cache` from `seed`: each output as a link, each index entry as a copy of its own, and a
/// record that the cache was trimmed now.
fn link_entries(seed: &Path, cache: &Path) {
    for (path, output) in entries(seed) {
        let relative = path.strip_prefix(seed).unwrap();
        let destination = cache.join(relative);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        if output {
            match fs::hard_link(&path, &destination) {
                Ok(()) => {}
                // An output is named by its content, so the other library's is the same.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!(
                    "link the Go seed into {}, which must sit under {DISK}: {error}",
                    cache.display()
                ),
            }
        } else {
            fs::copy(&path, &destination).unwrap();
        }
    }
    // Go trims a cache it has no record of trimming today when it closes it, removing every entry
    // unused for five days, which a seed's entries soon are.
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    fs::write(cache.join("trim.txt"), now.as_secs().to_string()).unwrap();
}

#[test]
fn a_fixture_cache_shares_the_outputs_and_owns_its_index_entries() {
    let root = tempfile::tempdir_in(DISK).unwrap();
    let source = root.path().join("source");
    let (one, two) = (root.path().join("one"), root.path().join("two"));
    let (output, index) = ("00/sample-d", "00/sample-a");
    fs::create_dir_all(source.join("00")).unwrap();
    fs::write(source.join("README"), "seed description").unwrap();
    fs::write(source.join(output), "compiled archive").unwrap();
    fs::write(source.join(index), "v1 action output").unwrap();
    for copy in [&one, &two] {
        link_entries(&source, copy);
        assert!(!copy.join("README").exists());
        assert!(copy.join("trim.txt").is_file());
        assert_eq!(
            fs::read_to_string(copy.join(output)).unwrap(),
            "compiled archive"
        );
    }
    fs::write(one.join(index), "v1 rewritten").unwrap();
    for untouched in [&source, &two] {
        assert_eq!(
            fs::read_to_string(untouched.join(index)).unwrap(),
            "v1 action output"
        );
    }
}

#[test]
fn a_new_seed_removes_the_old_ones_no_test_reads() {
    let root = tempfile::tempdir_in(DISK).unwrap();
    let seed = |name: &str| {
        let path = root.path().join(format!("go-stdlib-{name}"));
        fs::create_dir_all(path.join("00")).unwrap();
        fs::write(path.join("00/sample-d"), "compiled archive").unwrap();
        path
    };
    let (old, read) = (seed("old-trimmed"), seed("read-trimmed"));
    let (kept, beside) = (seed("new-trimmed"), seed("new-ordinary"));
    let _reading = lock(&read.with_extension("lock"), Hold::Shared);
    prune(root.path(), &kept);
    assert!(!old.exists());
    let mut left: Vec<_> = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".lock"))
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "go-stdlib-new-ordinary",
            "go-stdlib-new-trimmed",
            "go-stdlib-read-trimmed"
        ],
        "nothing half removed stays"
    );
    for left in [read, kept, beside] {
        assert!(left.join("00/sample-d").is_file(), "{}", left.display());
    }
}

/// Two publishers can both list an old seed before either removes it.
#[test]
fn a_seed_that_another_publisher_removed_first_is_no_fault() {
    let root = tempfile::tempdir_in(DISK).unwrap();
    let seed = root.path().join("go-stdlib-old-trimmed");
    fs::create_dir_all(&seed).unwrap();
    discard_unread(root.path(), &seed);
    assert!(!seed.exists());
    discard_unread(root.path(), &seed);
}

/// While another test builds the ordinary library, one that needs the trimmed library goes on.
#[test]
fn a_fixture_waits_for_no_library_but_its_own() {
    let root = tempfile::tempdir_in(DISK).unwrap();
    fill(&root.path().join("published"), Library::Trimmed);
    let lock_file = Library::Ordinary.seed().with_extension("lock");
    let building = lock(&lock_file, Hold::Exclusive);
    let (send, filled) = std::sync::mpsc::channel();
    let cache = root.path().join("cache");
    std::thread::spawn(move || {
        fill(&cache, Library::Trimmed);
        send.send(()).unwrap();
    });
    let went_on = filled.recv_timeout(std::time::Duration::from_secs(60));
    drop(building);
    went_on.expect("the trimmed library came while the ordinary one was held");
}

#[test]
fn a_seed_counts_only_once_it_is_complete() {
    let root = tempfile::tempdir_in(DISK).unwrap();
    let seed = root.path().join("go-stdlib-cut");
    fs::create_dir_all(seed.join("00")).unwrap();
    fs::write(seed.join("00/sample-d"), "compiled archive").unwrap();
    assert!(!complete(&seed), "a folder cut short is no seed");
    fs::write(seed.join(COMPLETE), []).unwrap();
    assert!(complete(&seed));
}
