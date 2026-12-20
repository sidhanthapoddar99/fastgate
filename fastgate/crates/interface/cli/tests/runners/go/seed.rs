//! Give each Go fixture a build cache that already holds the standard library's compiled packages,
//! so a test compiles only its own code. One seed per toolchain and recipe is published once under
//! the test build's folder and never written again. A fixture's cache links the seed's outputs and
//! copies its index entries: Go rewrites an index entry in place, but never an output whose hash
//! matches, and the seed's outputs are read-only so a write to one fails loudly.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

/// The folder that holds the seed and every fixture home that links it, on one filesystem.
pub(super) const DISK: &str = env!("CARGO_TARGET_TMPDIR");

/// The Go build cache of the fixture whose home is `home`, seeded on first use. It goes away
/// with the home.
pub(super) fn cache(home: &Path) -> PathBuf {
    let cache = home.join("go-cache");
    if !cache.is_dir() {
        link_entries(&stdlib_seed(), &cache);
    }
    cache
}

/// Seeds the cache a test chose itself, such as fastgate's own cache folder for the project.
pub(super) fn prepare_private(cache: impl FnOnce() -> PathBuf) {
    let cache = cache();
    link_entries(&stdlib_seed(), &cache);
    // Go itself must prove that it opened the cache at this destination.
    assert!(!cache.join("README").exists());
}

fn stdlib_seed() -> PathBuf {
    let root = Path::new(DISK);
    fs::create_dir_all(root).expect("create the Go fixture artifact folder");
    let tool = go(root)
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
    if !seed.is_dir() {
        publish(root, &seed);
    }
    seed
}

/// Builds and runs one empty test, so the seed holds what every `go test` compiles beside its own
/// package, the test main's packages included.
fn publish(root: &Path, seed: &Path) {
    let _lock = lock(&seed.with_extension("lock"));
    if seed.is_dir() {
        return;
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
        let out = go(&cache)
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
    fs::rename(&cache, seed).expect("publish the completed Go stdlib cache");
}

fn go(cache: &Path) -> Command {
    let mut command = Command::new("go");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", cache)
        .env("TMPDIR", cache)
        .env("XDG_CONFIG_HOME", cache.join("config"))
        .env("GOPATH", cache.join("gopath"))
        .env("GOCACHE", cache)
        .env("GOENV", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .current_dir(cache);
    command
}

fn lock(path: &Path) -> File {
    let file = File::options()
        .create(true)
        .append(true)
        .open(path)
        .expect("open the Go fixture cache lock");
    file.lock().expect("lock the Go fixture cache");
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

/// Fills `cache` from `seed`: each output as a link, each index entry as a copy of its own.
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
fn a_go_fixture_compiles_only_its_own_package() {
    let sample =
        super::project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    let cache = cache(sample.home.path());
    for flags in [&["-trimpath"][..], &[][..]] {
        let out = go(&cache)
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
