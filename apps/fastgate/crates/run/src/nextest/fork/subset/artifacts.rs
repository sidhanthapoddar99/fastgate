//! Content identities for private producer output, keyed by nextest's stable binary ID.

use super::super::producer::Product;
use super::Environments;
use fastgate_observe::{InputKind, ordinary::declared_input};
use nextest_runner::list::{RustTestSuite, TestList};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_NATIVE_ENTRIES: usize = 32_768;
const MAX_NATIVE_BYTES: u64 = 512 * 1024 * 1024;

pub(in crate::nextest::fork) fn cohort_digests(
    root: &Path,
    cases: &TestList<'_>,
    product: &Product,
    deadline: Instant,
    environments: &Environments,
) -> BTreeMap<String, [u8; 32]> {
    if !product.proved() {
        return BTreeMap::new();
    }
    let until = fastgate_observe::probe::deadline(Some(deadline));
    let Some(common) = shared_native(root, cases, product, until) else {
        return BTreeMap::new();
    };
    let stamps = product.stamps();
    let digests = stamps
        .iter()
        .map(|stamp| (stamp.key().0, stamp.digest()))
        .collect();
    cases
        .iter()
        .filter_map(|suite| {
            let group = suite.binary_id.to_string();
            let environment = environments.groups.get(&group)?;
            suite_digest(
                suite,
                &common,
                environment,
                environments.runtime_policy.as_ref(),
                product,
                &digests,
            )
            .map(|digest| (group, digest))
        })
        .collect()
}

fn suite_digest(
    suite: &RustTestSuite<'_>,
    common: &[u8; 32],
    environment: &[u8; 32],
    runtime_policy: Option<&[u8; 32]>,
    product: &Product,
    digests: &BTreeMap<&Path, &[u8; 32]>,
) -> Option<[u8; 32]> {
    let path = suite.binary_path.as_std_path();
    let mut hash = Sha256::new();
    if product.mode == crate::contract::RustCaseMode::RetiredExecutables {
        hash.update(b"Rust retired executable cohort v2\0");
        hash.update(runtime_policy?);
    } else {
        hash.update(b"Rust test cohort v3\0");
    }
    hash.update(common);
    hash.update(environment);
    if !product.check(path) {
        return None;
    }
    bind_executable(&mut hash, product, digests, path)?;
    for (name, binary) in &suite.non_test_binaries {
        let path = binary.as_std_path();
        if !product.check(path) {
            return None;
        }
        word(&mut hash, name.as_bytes());
        bind_executable(&mut hash, product, digests, path)?;
    }
    Some(hash.finalize().into())
}

fn bind_executable(
    hash: &mut Sha256,
    product: &Product,
    digests: &BTreeMap<&Path, &[u8; 32]>,
    path: &Path,
) -> Option<()> {
    let (placement, relative) = product.private_output(path)?;
    hash.update([placement]);
    if product.mode == crate::contract::RustCaseMode::RetiredExecutables {
        word(hash, path.as_os_str().as_encoded_bytes());
    } else {
        word(hash, relative.as_os_str().as_encoded_bytes());
    }
    hash.update(digests.get(path)?);
    Some(())
}

/// A private search path can supply a new library to any test binary. Bind those directory
/// entries and bytes to every cohort. The ordinary input walk covers libraries outside
/// the producer's two directories.
fn shared_native(
    root: &Path,
    cases: &TestList<'_>,
    product: &Product,
    deadline: Instant,
) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"Rust shared native outputs\0");
    let paths =
        std::env::split_paths(cases.updated_dylib_path()).chain(cases.iter().filter_map(|suite| {
            suite
                .binary_path
                .parent()
                .map(|p| p.as_std_path().to_owned())
        }));
    let mut seen = std::collections::BTreeSet::new();
    let mut remaining = MAX_NATIVE_BYTES;
    for directory in paths.filter(|path| seen.insert(path.clone())) {
        if fastgate_observe::forbidden(&directory)
            || directory
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return None;
        }
        let Some((placement, relative)) = product.private_output(&directory) else {
            continue;
        };
        hash.update([b'D', placement]);
        word(&mut hash, relative.as_os_str().as_encoded_bytes());
        let libraries = libraries(&directory, &mut remaining, deadline)?;
        for library in libraries {
            fastgate_observe::probe::remaining(deadline).ok()?;
            hash.update(b"L");
            word(&mut hash, library.file_name()?.as_encoded_bytes());
            hash.update(
                declared_input(root, library, InputKind::FileBytes)
                    .ok()?
                    .digest(),
            );
        }
    }
    Some(hash.finalize().into())
}

fn libraries(directory: &Path, remaining: &mut u64, deadline: Instant) -> Option<Vec<PathBuf>> {
    match directory.canonicalize() {
        Ok(path) if path == directory => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        _ => return None,
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let mut libraries = Vec::new();
    for (number, entry) in entries.enumerate() {
        if number >= MAX_NATIVE_ENTRIES || Instant::now() >= deadline {
            return None;
        }
        let entry = entry.ok()?;
        if !shared_library_name(entry.file_name().as_encoded_bytes()) {
            continue;
        }
        let meta = entry.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        *remaining = remaining.checked_sub(meta.len())?;
        libraries.push(entry.path());
    }
    libraries.sort_unstable();
    Some(libraries)
}

fn shared_library_name(name: &[u8]) -> bool {
    name.ends_with(b".so") || name.windows(4).any(|part| part == b".so.")
}

fn word(hash: &mut Sha256, value: &[u8]) {
    hash.update(value.len().to_le_bytes());
    hash.update(value);
}
