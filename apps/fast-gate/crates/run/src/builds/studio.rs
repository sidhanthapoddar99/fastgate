//! Changes placement after Studio's own native profile and target routing have run.

use super::{cargo_config, namespace};
use crate::folder::Folder;
use fast_gate_config::{Run, RunKind};
#[cfg(test)]
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(crate) struct Entry {
    path: String,
    marker: PathBuf,
    pub(crate) target: PathBuf,
}

impl Entry {
    pub(crate) fn environment(&self) -> [(String, String); 2] {
        [
            ("PATH".to_owned(), self.path.clone()),
            ("MEMORY_SCOPE_ACTIVE".to_owned(), "1".to_owned()),
        ]
    }

    pub(crate) fn routed(&self) -> bool {
        self.marker.symlink_metadata().is_ok_and(|m| {
            m.is_file() && m.len() == 0 && m.uid() == rustix::process::geteuid().as_raw()
        })
    }
}

fn lane(run: &Run) -> Option<&'static str> {
    let name = match &run.kind {
        RunKind::Command { argv, .. }
            if argv.first().is_some_and(|s| s == "./ctl")
                && argv.get(1).is_some_and(|s| s == "test")
                && argv.len() == 3
                && run.wrap.is_empty() =>
        {
            argv[2].as_str()
        }
        RunKind::CargoTest(c) => manifest_lane(&c.manifest)?,
        RunKind::Nextest(n) => manifest_lane(&n.manifest)?,
        _ => return None,
    };
    match name {
        "agent-gateway" if run.wrap.is_empty() => Some("agent-gateway"),
        "document-service"
            if run.wrap.is_empty()
                || run.wrap == ["bash", "scripts/test/fast-gate-parts.sh", "document-native"] =>
        {
            Some("document-service")
        }
        _ => None,
    }
}

fn manifest_lane(manifest: &str) -> Option<&str> {
    manifest.strip_prefix("apps/")?.strip_suffix("/Cargo.toml")
}

pub(crate) fn applies(root: &Path, run: &Run) -> bool {
    run.cwd.as_deref().is_none_or(|cwd| cwd == root)
        && lane(run).is_some()
        && root.join("scripts/common/native-profile.ts").is_file()
        && root.join("scripts/common/package-cargo.sh").is_file()
}

pub(super) fn disk_path(root: &Path, run: &Run) -> Option<(PathBuf, PathBuf)> {
    if !applies(root, run) {
        return None;
    }
    let lane = lane(run)?;
    let workspace = root.join("apps").join(lane);
    let target = if lane == "document-service" {
        "target/dev-fast"
    } else {
        "target"
    };
    let target = workspace.join(target);
    Some((workspace, target))
}

pub(crate) fn prepare(
    root: &Path,
    run: &Run,
    cache: &Path,
    scratch: &Folder,
    scope: &str,
) -> Result<Entry, String> {
    let lane = lane(run).ok_or("no supported Studio native Cargo entry")?;
    if !applies(root, run) || cargo_config::Config::read(root, &run.env)?.custom() {
        return Err(
            "the Studio native routing or Cargo configuration could not be verified".into(),
        );
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let workspace = root.join("apps").join(lane);
    if workspace.canonicalize().ok().as_ref() != Some(&workspace) {
        return Err("the Studio Cargo workspace is not at its managed path".into());
    }
    let manifest = workspace.join("Cargo.toml");
    let (_, expected) = disk_path(&root, run).ok_or("the Studio disk target was not found")?;
    let target = namespace(cache, &workspace, &expected)?;
    let path = run.env.get("PATH").map(String::as_str).map_or_else(
        || std::env::var("PATH").map_err(|error| error.to_string()),
        |path| Ok(path.to_owned()),
    )?;
    let cargo = cargo_on(&root, &path)?;
    let folder = scratch.claim_child("studio-cargo")?;
    let marker = folder.path().join("routed");
    let script = script(&manifest, &expected, &target, &cargo, &marker, scope)?;
    folder.replace_executable("cargo", script.as_bytes())?;
    let path = std::env::join_paths(
        std::iter::once(folder.path().to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .map_err(|error| error.to_string())?
    .into_string()
    .map_err(|_| "Studio's scoped PATH is not UTF-8")?;
    Ok(Entry {
        path,
        marker,
        target,
    })
}

fn cargo_on(root: &Path, value: &str) -> Result<PathBuf, String> {
    for dir in std::env::split_paths(value) {
        let cargo = root.join(dir).join("cargo");
        if cargo
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            // Keep the basename and the toolchain selector, including a mise or rustup shim.
            return Ok(cargo);
        }
    }
    Err("the original Cargo executable was not found".into())
}

fn script(
    manifest: &Path,
    expected: &Path,
    target: &Path,
    cargo: &Path,
    marker: &Path,
    scope: &str,
) -> Result<String, String> {
    let quote = |path: &Path| {
        path.to_str()
            .map(|s| format!("'{}'", s.replace('\'', "'\\''")))
            .ok_or("a Studio Cargo path is not UTF-8")
    };
    Ok(format!(
        "#!/bin/bash\nmanifest={}\nexpected={}\nram={}\nreal={}\nmarker={}\nexpected_scope={}\n{}",
        quote(manifest)?,
        quote(expected)?,
        quote(target)?,
        quote(cargo)?,
        quote(marker)?,
        quote(Path::new(scope))?,
        include_str!("studio.sh"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn managed_native_output_redirects_and_portable_cargo_passes_through() {
        let f = tempfile::tempdir().expect("fixture");
        let base = f.path();
        let manifest = base.join("Cargo.toml");
        let expected = base.join("target");
        let ram = base.join("ram");
        let cargo = base.join("real-cargo");
        let marker = base.join("routed");
        fs::write(&manifest, "[package]\nname='fixture'\n").expect("manifest");
        fs::write(
            &cargo,
            "#!/bin/sh\nprintf '%s\\n' \"$CARGO_TARGET_DIR\" \"$CARGO_BUILD_BUILD_DIR\" \"$@\"\n",
        )
        .expect("fake Cargo");
        fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).expect("executable");
        let adapter = base.join("cargo");
        fs::write(
            &adapter,
            script(&manifest, &expected, &ram, &cargo, &marker, "").expect("script"),
        )
        .expect("adapter");
        let run = |args: &[&str]| {
            let result = Command::new("/bin/bash")
                .arg(&adapter)
                .args(args)
                .env_clear()
                .output()
                .expect("run fixture");
            assert!(result.status.success(), "{result:?}");
            String::from_utf8(result.stdout).expect("output")
        };
        let env = run(&[
            "test",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--target-dir",
            expected.to_str().unwrap(),
        ]);
        assert_eq!(env.lines().take(2).collect::<Vec<_>>(), vec![""; 2]);
        assert!(env.ends_with(&format!("--target-dir\n{}\n", ram.display())));
        assert!(marker.exists());
        fs::remove_file(&marker).expect("clear fixture marker");
        let portable = run(&["metadata", "--manifest-path", manifest.to_str().unwrap()]);
        assert!(portable.starts_with("\n\nmetadata\n"));
        let cross = run(&[
            "test",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--target",
            "wasm32-wasip1",
        ]);
        assert!(cross.starts_with("\n\ntest\n"));
        assert!(!marker.exists());

        fs::write(
            &adapter,
            script(
                &manifest,
                &expected,
                &ram,
                &cargo,
                &marker,
                "unrelated-fixture-cgroup.slice",
            )
            .expect("scoped script"),
        )
        .expect("replace fixture adapter");
        let refused = Command::new("/bin/bash")
            .arg(&adapter)
            .args([
                "test",
                "--manifest-path",
                manifest.to_str().unwrap(),
                "--target-dir",
                expected.to_str().unwrap(),
            ])
            .env_clear()
            .output()
            .expect("escaped fixture");
        assert_eq!(refused.status.code(), Some(3));
        assert!(!marker.exists());
    }
}
