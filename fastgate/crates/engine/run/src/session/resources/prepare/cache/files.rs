//! Verify every byte while making a private copy. No links to shared files.
use fastgate_base::fs::{claimed::Claimed, file, inspect, regular};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const INVALID: &str = "prepared output must contain only plain files and directories";

pub(in crate::session::resources::prepare) fn transfer(
    key: &str,
    source: &Claimed,
    target: Option<&Claimed>,
    check: impl Fn() -> Result<(), String>,
) -> Result<Option<String>, String> {
    let mut modes = Vec::new();
    let mut has_file = false;
    let mut hash = Sha256::new_with_prefix(key.as_bytes());
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        check()?;
        Claimed::reopen_claim(source.path(), source.identity())?;
        if let Some(target) = target {
            Claimed::reopen_claim(target.path(), target.identity())?;
        }
        let names = entries(source, &dir)?;
        for name in names {
            if fastgate_base::forbidden(&name) {
                return Err("private file in prepared output".into());
            }
            let meta = inspect::metadata(source.path(), &name)
                .map_err(|_| INVALID)?
                .ok_or(INVALID)?;
            let bytes = name.as_os_str().as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
            let dst = target.map(|target| target.path().join(&name));
            if meta.is_dir() {
                hash.update([0]);
                hash.update(file::attributes(&meta).to_le_bytes());
                if let Some(dst) = dst {
                    fs::create_dir(&dst).map_err(|_| INVALID)?;
                    modes.push((dst, meta.permissions()));
                }
                pending.push(name);
            } else if meta.is_file() {
                has_file = true;
                hash.update([1]);
                copy_file(&source.path().join(name), dst.as_deref(), &mut hash, &check)?;
            } else {
                return Err(INVALID.into());
            }
        }
    }
    // A read-only directory must receive its children before its mode.
    for (dir, mode) in modes.into_iter().rev() {
        fs::set_permissions(dir, mode).map_err(|_| INVALID)?;
    }
    Ok(has_file.then(|| fastgate_base::hex::encode(hash.finalize())))
}

fn copy_file(
    src: &Path,
    dst: Option<&Path>,
    hash: &mut Sha256,
    check: &impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut f = regular::open(src).map_err(|_| INVALID)?.ok_or(INVALID)?;
    if file::hard_link_count(&f).map_err(|_| INVALID)? != 1 {
        return Err(INVALID.into());
    }
    let Some(dst) = dst else { return Ok(()) };
    let before = inspect::Identity::from_file(&f).map_err(|_| INVALID)?;
    let meta = f.metadata().map_err(|_| INVALID)?;
    hash.update(file::attributes(&meta).to_le_bytes());
    hash.update(meta.len().to_le_bytes());
    let mut out = fs::File::create_new(dst).map_err(|_| INVALID)?;
    let mut buf = [0u8; 65536];
    let mut written = 0usize;
    loop {
        if written.is_multiple_of(16) {
            check()?;
        }
        written += 1;
        let n = f.read(&mut buf).map_err(|_| INVALID)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|_| INVALID)?;
        hash.update(&buf[..n]);
    }
    if before != inspect::Identity::from_file(&f).map_err(|_| INVALID)? {
        return Err("prepared file changed during the copy".into());
    }
    out.set_permissions(meta.permissions())
        .map_err(|_| INVALID.into())
}

fn entries(source: &Claimed, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut names = fs::read_dir(source.path().join(dir))
        .map_err(|_| INVALID)?
        .map(|entry| entry.map(|e| dir.join(e.file_name())))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| INVALID)?;
    names.sort_unstable();
    Ok(names)
}
