//! Reuse standard-library build artifacts without sharing a cache between tests of cache placement.

use fastgate_tree::Digest;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

fn runtime_cache() -> Option<PathBuf> {
    let cache = PathBuf::from(std::env::var_os("FG_TEST_GO_CACHE")?);
    assert!(
        cache.is_absolute() && cache.is_dir(),
        "private Go fixture cache"
    );
    Some(cache)
}

pub(super) fn suite_cache() -> Option<PathBuf> {
    let cache = runtime_cache()?;
    let _lock = lock(&cache.join("seed.lock"));
    let ready = cache.join("seeded");
    if !ready.is_file() {
        copy_entries(&stdlib_seed(&cache), &cache);
        fs::write(&ready, []).expect("publish the completed suite cache");
    }
    Some(cache)
}

pub(super) fn prepare_private(cache: impl FnOnce() -> PathBuf) {
    if let Some(runtime) = runtime_cache() {
        let cache = cache();
        copy_entries(&stdlib_seed(&runtime), &cache);
        // Go itself must prove that it opened the cache at this destination.
        assert!(!cache.join("README").exists());
    }
}

fn stdlib_seed(runtime: &Path) -> PathBuf {
    let tool = go(runtime)
        .args(["env", "GOVERSION", "GOROOT", "GOOS", "GOARCH"])
        .output()
        .expect("identify the Go fixture toolchain");
    assert!(tool.status.success(), "{}", crate::common::stderr(&tool));
    let recipe = include_bytes!("seed.rs").as_slice();
    let key = Digest::of(&[recipe, &tool.stdout].concat());
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let seed = root.join(format!("go-stdlib-{key}"));
    if !seed.is_dir() {
        publish(root, &seed);
    }
    seed
}

fn publish(root: &Path, seed: &Path) {
    fs::create_dir_all(root).expect("create the Go fixture artifact folder");
    let _lock = lock(&seed.with_extension("lock"));
    if seed.is_dir() {
        return;
    }
    let staging = tempfile::tempdir_in(root).expect("stage the Go stdlib cache");
    let cache = staging.path().join("cache");
    fs::create_dir(&cache).unwrap();
    // Ordinary and trimmed builds use different action keys. Both compile only stdlib.
    for flags in [&["-trimpath"][..], &[][..]] {
        let out = go(&cache)
            .args(["build", "-p=2"])
            .args(flags)
            .arg("testing")
            .output()
            .expect("compile the Go stdlib fixture");
        assert!(out.status.success(), "{}", crate::common::stderr(&out));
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

fn copy_entries(seed: &Path, cache: &Path) {
    for bucket in fs::read_dir(seed).expect("read the Go stdlib cache") {
        let bucket = bucket.unwrap();
        let name = bucket.file_name();
        let name_bytes = name.as_encoded_bytes();
        if name_bytes.len() != 2 || !name_bytes.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let destination = cache.join(name);
        fs::create_dir_all(&destination).unwrap();
        for entry in fs::read_dir(bucket.path()).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
fn stdlib_cache_artifacts_are_copied_without_sharing_state() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let source = root.path().join("source");
    let one = root.path().join("one");
    let two = root.path().join("two");
    let artifact = "00/sample-d";
    fs::create_dir_all(source.join("00")).unwrap();
    fs::write(source.join("README"), "seed description").unwrap();
    fs::write(source.join(artifact), "compiled archive").unwrap();
    for copy in [&one, &two] {
        copy_entries(&source, copy);
        assert!(!copy.join("README").exists());
    }
    fs::write(one.join(artifact), "changed").unwrap();
    for untouched in [source, two] {
        assert_eq!(
            fs::read_to_string(untouched.join(artifact)).unwrap(),
            "compiled archive"
        );
    }
}
