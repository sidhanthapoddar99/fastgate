//! Bind Rust source coverage to the sidecars of the artifacts Cargo just reported.

mod attributes;
mod dep_info;
mod modules;
mod platform;

use super::report::Artifact as ClippyArtifact;
use fastgate_base::parallel;
use fastgate_diag::findings::Finding;
use fastgate_diag::findings::finding::{lexical, slashed};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// The local Rust files the build read, and those it compiled as modules of a crate.
pub(super) struct Inputs {
    pub(super) read: Vec<String>,
    pub(super) checked: Vec<String>,
}

pub(super) fn read(
    root: &Path,
    workspace: &Path,
    build_dir: &Path,
    artifacts: &[ClippyArtifact],
    (rustc, threads): (&Path, usize),
) -> Result<Inputs, String> {
    let paths = parallel::ordered(artifacts, threads, |artifact| {
        artifact_inputs(workspace, build_dir, artifact, &root.join(&artifact.source))
    });
    let paths: Vec<_> = (artifacts.iter().zip(paths))
        .map(|(artifact, paths)| {
            let panicked = || format!("could not look at dep-info for `{}`", artifact.source);
            paths.ok_or_else(panicked)?
        })
        .collect::<Result<_, _>>()?;
    // What a build script wrote is no source.
    let local: BTreeMap<String, &Path> = (paths.iter().flatten())
        .filter(|path| !path.starts_with(build_dir))
        .filter_map(|path| Some((path.strip_prefix(root).ok()?, path.as_path())))
        .filter(|(local, _)| local.extension().is_some_and(|end| end == "rs"))
        .map(|(local, path)| (slashed(local), path))
        .collect();
    let sources = local.values().copied();
    let sources: Vec<_> = sources
        .filter(|path| !fastgate_base::forbidden(path))
        .collect();
    let mut sources = modules::Sources::ahead(&sources, threads);
    let mut checked = BTreeSet::new();
    let mut targets = BTreeMap::new();
    for (artifact, paths) in artifacts.iter().zip(&paths) {
        let source = root.join(&artifact.source);
        let built_for = (artifact.outputs.iter())
            .map(|output| platform::built_for(build_dir, Path::new(output)))
            .reduce(|one, other| one.filter(|one| Some(one) == other.as_ref()))
            .flatten();
        let target = built_for.map(|triple| {
            &*targets
                .entry(triple.clone())
                .or_insert_with(|| platform::Target::of(rustc, triple))
        });
        let absent_is_unset = target.is_some()
            && !(artifact.outputs.iter()).any(|output| platform::may_add_fixed(Path::new(output)));
        let facts = attributes::Facts {
            features: &artifact.features,
            test: artifact.test,
            target,
            absent_is_unset,
        };
        let modules = modules::checked(root, &source, paths, &facts, &mut sources);
        let sources = (modules.iter()).filter(|path| !root.join(path).starts_with(build_dir));
        checked.extend(sources.map(|path| slashed(path)));
    }
    Ok(Inputs {
        read: local.into_keys().collect(),
        checked: checked.into_iter().collect(),
    })
}

/// The files that `findings` name, without those that this build wrote: a file that a build script
/// makes is new in every build, and is no source that moved.
pub(super) fn sources(root: &Path, build_dir: &Path, findings: &[Finding]) -> Vec<String> {
    let files = findings.iter().filter_map(|finding| finding.file.as_ref());
    files
        .filter(|file| !root.join(file).starts_with(build_dir))
        .cloned()
        .collect()
}

/// The lexical paths in every dep-info sidecar of one artifact, which must name its crate root.
fn artifact_inputs(
    workspace: &Path,
    build_dir: &Path,
    artifact: &ClippyArtifact,
    source: &Path,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut inputs = BTreeSet::new();
    let mut found = false;
    for output in &artifact.outputs {
        let sidecar = sidecar(build_dir, output).map_err(|why| {
            format!(
                "could not resolve dep-info for `{}`: {why}",
                artifact.source
            )
        })?;
        let Some(sidecar) = sidecar else {
            continue;
        };
        let paths = dep_info::paths(&sidecar, workspace)
            .map_err(|_| format!("could not read dep-info for `{}`", artifact.source))?;
        let paths: BTreeSet<_> = paths.iter().map(|path| lexical(path)).collect();
        if !paths.contains(source) {
            return Err(format!(
                "dep-info did not name its crate root `{}`",
                artifact.source
            ));
        }
        found = true;
        inputs.extend(paths);
    }
    if !found {
        return Err(format!(
            "Cargo supplied no dep-info for `{}`",
            artifact.source
        ));
    }
    Ok(inputs)
}

fn sidecar(build_dir: &Path, output: &str) -> io::Result<Option<PathBuf>> {
    let path = Path::new(output);
    if !path.is_absolute() || !path.starts_with(build_dir) {
        return Err(io::Error::other(
            "Cargo reported an artifact outside its build directory",
        ));
    }
    let path = fastgate_base::path::canonical(path)?;
    if !path.starts_with(build_dir) {
        return Err(io::Error::other(
            "Cargo artifact resolved outside its build directory",
        ));
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("Cargo artifact has no UTF-8 filename"))?;

    // Check emits lib<crate>-<hash>.rmeta. Rustc omits the lib prefix in its sidecar.
    let stem = match path.extension().and_then(|ext| ext.to_str()) {
        Some("rmeta" | "rlib" | "so") => filename
            .rsplit_once('.')
            .map(|(stem, _)| stem.strip_prefix("lib").unwrap_or(stem))
            .unwrap_or(filename),
        None if filename == "build-script-build" => return legacy_build_script(&path, build_dir),
        None => filename,
        _ => return Ok(None),
    };
    rooted_sidecar(build_dir, &path.with_file_name(format!("{stem}.d")))
}

fn rooted_sidecar(build_dir: &Path, candidate: &Path) -> io::Result<Option<PathBuf>> {
    match fastgate_base::path::canonical(candidate) {
        Ok(path) if path.starts_with(build_dir) => Ok(Some(path)),
        Ok(_) => Err(io::Error::other(
            "dep-info resolved outside the build directory",
        )),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(why) => Err(why),
    }
}

fn legacy_build_script(path: &Path, build_dir: &Path) -> io::Result<Option<PathBuf>> {
    // Older Cargo links this stable output to its hashed sibling in build/<package>-<hash>/.
    let Some((_, hash)) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('-'))
    else {
        return Ok(None);
    };
    if hash.len() != 16 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let stem = format!("build_script_build-{hash}");
    let resolved = path.with_file_name(&stem);
    let original = resolved.symlink_metadata()?;
    if !original.is_file()
        || fastgate_base::fs::file::id_following(path)?
            != fastgate_base::fs::file::id_with_metadata(&resolved, &original)?
    {
        return Ok(None);
    }
    rooted_sidecar(build_dir, &path.with_file_name(format!("{stem}.d")))
}

#[cfg(test)]
mod tests;
