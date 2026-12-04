//! Exact-tree credit is scoped to the checkout, base, executable and landing settings.

use super::launch;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
pub(super) struct Evidence {
    pub rung_ms: BTreeMap<String, u64>,
}

pub(super) fn key(
    tree: &str,
    head: &str,
    base: &str,
    checkout: &Path,
    home: &Path,
    selected: bool,
) -> io::Result<String> {
    let mut hash = Sha256::new();
    let recipe = if selected {
        b"fastgate-landing-select-v1".as_slice()
    } else {
        b"fastgate-landing-full-v1".as_slice()
    };
    for bytes in [
        recipe,
        tree.as_bytes(),
        head.as_bytes(),
        base.as_bytes(),
        checkout.as_os_str().as_bytes(),
    ] {
        feed(&mut hash, bytes);
    }
    for (name, value) in launch::environment() {
        feed(&mut hash, name.as_bytes());
        feed(&mut hash, value.as_bytes());
    }
    let (files, profile) = settings(checkout, home)?;
    for file in files {
        stamp(&mut hash, &file)?;
    }
    pin(&mut hash, &profile)?;
    local_inputs(&mut hash, checkout)?;
    Ok(fastgate_tree::Digest(hash.finalize().into()).to_string())
}

fn local_inputs(hash: &mut Sha256, checkout: &Path) -> io::Result<()> {
    let ignored = super::preflight::git_command(checkout)
        .args([
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ])
        .output()?;
    if !ignored.status.success() || ignored.stdout.len() > 1 << 20 {
        return Err(io::Error::other(
            "could not list the checkout's ignored settings",
        ));
    }
    for name in ignored
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let path = Path::new(std::ffi::OsStr::from_bytes(name));
        if matches!(
            name,
            b"apps/fastgate/target/" | b"tools/parity/target/" | b"target/" | b"logs/"
        ) {
            continue;
        }
        stamp(hash, &checkout.join(path))?;
    }
    Ok(())
}

fn settings(checkout: &Path, home: &Path) -> io::Result<([PathBuf; 6], PathBuf)> {
    let account = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("no account home for the gate profile"))?;
    Ok((
        [
            std::env::current_exe()?,
            checkout.join(".env"),
            checkout.join("fastgate.local.toml"),
            checkout.join("config.local.yaml"),
            home.join("fastgate.toml"),
            account.join(".config/mise/config.toml"),
        ],
        account.join(".local/state/fast-gate-dev"),
    ))
}

fn pin(hash: &mut Sha256, profile: &Path) -> io::Result<()> {
    let active = profile.join("active");
    let invalid = || io::Error::other("could not verify the exact landing profile");
    let bytes = fastgate_home::regular::read(&active, 1024).map_err(|_| invalid())?;
    let Some(bytes) = bytes else {
        feed(hash, b"no-profile");
        return Ok(());
    };
    let record = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let name = record
        .split_ascii_whitespace()
        .next()
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
                && !matches!(*name, "." | "..")
        })
        .ok_or_else(invalid)?;
    feed(hash, &bytes);
    let pin = profile.join("pins").join(name);
    stamp(hash, &pin.join("source"))?;
    stamp(hash, &pin.join("binary"))
}

fn stamp(hash: &mut Sha256, file: &Path) -> io::Result<()> {
    feed(hash, file.as_os_str().as_bytes());
    let info = match fs::metadata(file) {
        Ok(info) => info,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            feed(hash, b"absent");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if !info.is_file() {
        return Err(io::Error::other("a landing setting is not a regular file"));
    }
    feed(
        hash,
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            info.dev(),
            info.ino(),
            info.size(),
            info.mtime(),
            info.mtime_nsec(),
            info.ctime(),
            info.ctime_nsec()
        )
        .as_bytes(),
    );
    Ok(())
}

fn feed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update(bytes.len().to_le_bytes());
    hash.update(bytes);
}

pub(super) fn get(home: &Path, key: &str) -> Option<Evidence> {
    let path = path(home, key);
    let bytes = fastgate_home::regular::read(&path, 8192).ok()??;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn save(home: &Path, key: &str, evidence: &Evidence) -> fastgate_diag::Result<()> {
    let file = path(home, key);
    let dir = file
        .parent()
        .expect("an exact-tree receipt has a directory");
    fs::create_dir_all(dir).map_err(super::io_fault)?;
    let _ = fastgate_home::atomic::write(
        &file,
        &serde_json::to_vec(evidence).map_err(|error| super::fault(error.to_string()))?,
    )?;
    Ok(())
}

fn path(home: &Path, key: &str) -> PathBuf {
    home.join("runs/landing-exact").join(format!("{key}.json"))
}
