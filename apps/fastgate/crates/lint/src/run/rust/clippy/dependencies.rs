//! Bind Rust source coverage to the sidecars of the artifacts Cargo just reported.

use crate::finding::{lexical, slashed};
use crate::parse::ClippyArtifact;
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) fn read(
    root: &Path,
    workspace: &Path,
    build_dir: &Path,
    artifacts: &[ClippyArtifact],
) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    for artifact in artifacts {
        let source = root.join(&artifact.source);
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
            let paths = fastgate_observe::rustc_dep_info_paths(&sidecar, workspace)
                .map_err(|_| format!("could not read dep-info for `{}`", artifact.source))?;
            let paths: BTreeSet<_> = paths.iter().map(|path| lexical(path)).collect();
            if !paths.contains(&source) {
                return Err(format!(
                    "dep-info did not name its crate root `{}`",
                    artifact.source
                ));
            }
            found = true;
            files.extend(paths.iter().filter_map(|path| {
                let local = path.strip_prefix(root).ok()?;
                (local.extension()? == "rs").then(|| slashed(local))
            }));
        }
        if !found {
            return Err(format!(
                "Cargo supplied no dep-info for `{}`",
                artifact.source
            ));
        }
    }
    Ok(files.into_iter().collect())
}

fn sidecar(build_dir: &Path, output: &str) -> io::Result<Option<PathBuf>> {
    let path = Path::new(output);
    if !path.is_absolute() || !path.starts_with(build_dir) {
        return Err(io::Error::other(
            "Cargo reported an artifact outside its build directory",
        ));
    }
    let path = path.canonicalize()?;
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
    match candidate.canonicalize() {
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
    let linked = path.metadata()?;
    let original = path.with_file_name(&stem).symlink_metadata()?;
    if !original.is_file() || (linked.dev(), linked.ino()) != (original.dev(), original.ino()) {
        return Ok(None);
    }
    rooted_sidecar(build_dir, &path.with_file_name(format!("{stem}.d")))
}
