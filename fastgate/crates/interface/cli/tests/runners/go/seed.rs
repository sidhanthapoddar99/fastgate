//! Give each Go fixture a build cache that already holds the standard library's compiled packages,
//! so a test compiles only its own code. One seed per toolchain and recipe is published once under
//! the test build's folder and never written again. A fixture's cache links the seed's outputs and
//! copies its index entries: Go rewrites an index entry in place, but never an output whose hash
//! matches, and the seed's outputs are read-only so a write to one fails loudly.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::SystemTime,
};

/// The folder that holds the seed and every fixture home that links it, on one filesystem.
pub(super) const DISK: &str = env!("CARGO_TARGET_TMPDIR");

/// The Go build cache of the fixture whose home is `home`, seeded on first use. It goes away
/// with the home.
pub(super) fn cache(home: &Path) -> PathBuf {
    let cache = home.join("go-cache");
    if !cache.is_dir() {
        seed_into(&cache);
    }
    cache
}

/// Seeds the cache a test chose itself, such as fastgate's own cache folder for the project.
pub(super) fn prepare_private(cache: impl FnOnce() -> PathBuf) {
    let cache = cache();
    seed_into(&cache);
    // Go itself must prove that it opened the cache at this destination.
    assert!(!cache.join("README").exists());
}

/// Fills `cache` from this toolchain's seed, which it holds against a prune while it reads it.
fn seed_into(cache: &Path) {
    static SEED: OnceLock<PathBuf> = OnceLock::new();
    let seed = SEED.get_or_init(stdlib_seed);
    loop {
        let held = lock(&seed.with_extension("lock"), Hold::Shared);
        if complete(seed) {
            link_entries(seed, cache);
            return;
        }
        // A test build of another version of this file pruned it.
        drop(held);
        publish(seed);
    }
}

fn stdlib_seed() -> PathBuf {
    let root = Path::new(DISK);
    fs::create_dir_all(root).expect("create the Go fixture artifact folder");
    let home = tempfile::tempdir_in(root).expect("a home for go env");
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
    assert!(tool.status.success(), "{}", crate::common::stderr(&tool));
    let recipe = include_bytes!("seed.rs").as_slice();
    let key = crate::common::digest(&[recipe, &tool.stdout].concat());
    let seed = root.join(format!("go-stdlib-{key}"));
    if !complete(&seed) {
        publish(&seed);
    }
    seed
}

/// The file a seed gets last, before it is published: a folder without it is not a seed.
const COMPLETE: &str = "complete";

fn complete(seed: &Path) -> bool {
    seed.join(COMPLETE).is_file()
}

/// Builds and runs one empty test, so the seed holds what every `go test` compiles beside its own
/// package, the test main's packages included. Then removes the seeds of other versions of this
/// file, so a test build keeps one seed and not one per edit.
fn publish(seed: &Path) {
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
    // Ordinary and trimmed builds use different action keys.
    for flags in [&["-trimpath"][..], &[][..]] {
        let out = go(staging.path(), &cache)
            .current_dir(&module)
            .args(["test", "-p=2", "-count=1"])
            .args(flags)
            .arg(".")
            .output()
            .expect("compile the Go stdlib fixture");
        assert!(out.status.success(), "{}", crate::common::stderr(&out));
    }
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

/// Removes every other seed that no test is reading, holding its lock until the seed is gone. Its
/// lock file stays, because a test that waits on it may hold it open.
fn prune(root: &Path, kept: &Path) {
    for entry in fs::read_dir(root).expect("list the Go fixture artifact folder") {
        let path = entry.unwrap().path();
        let other = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("go-stdlib-") && !name.ends_with(".lock"));
        if !other || path == kept || !path.is_dir() {
            continue;
        }
        let Ok(held) = File::options()
            .create(true)
            .append(true)
            .open(path.with_extension("lock"))
        else {
            continue;
        };
        if held.try_lock().is_ok() {
            discard(root, &path);
        }
        drop(held);
    }
}

/// Moves `path` out of its name in one step, then removes it, so no reader meets it half removed.
/// A removal cut short leaves a temporary folder, never a seed.
fn discard(root: &Path, path: &Path) {
    let trash = tempfile::tempdir_in(root).expect("a folder to discard the seed into");
    fs::rename(path, trash.path().join("seed")).expect("move the seed out of its name");
}

/// `go` with its home, temporary files and settings in `home`, and its build cache in `cache`.
fn go(home: &Path, cache: &Path) -> Command {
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
fn entries(cache: &Path) -> Vec<(PathBuf, bool)> {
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

/// Fills `cache` from `seed`: each output as a link, each index entry as a copy of its own, and a
/// record that the cache was trimmed now.
fn link_entries(seed: &Path, cache: &Path) {
    for (path, output) in entries(seed) {
        let relative = path.strip_prefix(seed).unwrap();
        let destination = cache.join(relative);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        if output {
            fs::hard_link(&path, &destination).unwrap_or_else(|error| {
                panic!(
                    "link the Go seed into {}, which must sit under {DISK}: {error}",
                    cache.display()
                )
            });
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
    let (old, read, kept) = (seed("old"), seed("read"), seed("new"));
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
        ["go-stdlib-new", "go-stdlib-read"],
        "nothing half removed stays"
    );
    assert!(read.join("00/sample-d").is_file());
    assert!(kept.join("00/sample-d").is_file());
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

#[test]
fn a_go_fixture_compiles_only_its_own_package() {
    let sample =
        super::project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    compiles_only_the_fixture(&sample, &cache(sample.home.path()));
}

/// Go trims every entry unused for five days when it closes a cache it has not trimmed today, so a
/// seed older than that must not lose a fixture the entries its first command left unused.
#[test]
fn a_fixture_cache_keeps_entries_older_than_go_trims() {
    let sample =
        super::project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    let cache = cache(sample.home.path());
    let month_ago = SystemTime::now() - std::time::Duration::from_secs(30 * 86_400);
    for (path, output) in entries(&cache) {
        if !output {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(month_ago)
                .unwrap();
        }
    }
    compiles_only_the_fixture(&sample, &cache);
}

/// Runs the fixture's tests in `cache`, trimmed and then ordinary, and checks that each compiled
/// only the fixture's package and its test main.
#[track_caller]
fn compiles_only_the_fixture(sample: &super::Sample, cache: &Path) {
    for flags in [&["-trimpath"][..], &[][..]] {
        let out = go(sample.home.path(), cache)
            .current_dir(sample.dir.path())
            .args(["test", "-x", "-p=2", "-count=1"])
            .args(flags)
            .arg(".")
            .output()
            .expect("run go test");
        let log = crate::common::stderr(&out);
        assert!(out.status.success(), "{log}");
        assert_eq!(
            compiled(&log),
            ["example.test/fixture", "main"],
            "{flags:?}"
        );
    }
}

/// The packages `go test -x` compiled, by the import path each compile names.
fn compiled(log: &str) -> Vec<&str> {
    let mut packages: Vec<_> = log
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            words.next()?.ends_with("/compile").then_some(())?;
            words.skip_while(|word| *word != "-p").nth(1)
        })
        .collect();
    packages.sort_unstable();
    packages
}
