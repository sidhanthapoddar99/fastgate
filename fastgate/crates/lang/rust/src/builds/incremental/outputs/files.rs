//! Copy the whole Cargo unit, preserving the times that Cargo compares.
//! Only regular outputs are packable. Archives have no executable name.

use super::parent;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(super) const PACKED: &str = ".fastgate-packed";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Plain,
    Pack,
    Spill,
}

#[derive(Serialize, Deserialize)]
struct Item {
    path: PathBuf,
    time: SystemTime,
    executable: bool,
    size: u64,
}

impl Item {
    fn at(base: &Path, file: &Path) -> io::Result<Self> {
        let meta = file.symlink_metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("not a regular build output"));
        }
        Ok(Self {
            path: file
                .strip_prefix(base)
                .map_err(io::Error::other)?
                .to_owned(),
            time: meta.modified()?,
            executable: meta.permissions().mode() & 0o111 != 0,
            size: meta.len(),
        })
    }

    fn program(&self) -> bool {
        self.executable
            && self.path.starts_with("out")
            && !matches!(
                self.path.extension().and_then(|s| s.to_str()),
                Some("so" | "dylib")
            )
    }

    fn copy(&self, stage: &Path, mut from: impl Read, written: &AtomicU64) -> io::Result<()> {
        if !self
            .path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::Error::other("invalid archive path"));
        }
        let to = stage.join(&self.path);
        fs::create_dir_all(parent(&to)?)?;
        let mut file = File::create_new(to)?;
        let bytes = io::copy(&mut from, &mut file)?;
        written.fetch_add(bytes, Ordering::Relaxed);
        if bytes != self.size {
            return Err(io::Error::other("incomplete unit copy"));
        }
        file.set_permissions(Permissions::from_mode(if self.executable {
            0o700
        } else {
            0o600
        }))?;
        file.set_modified(self.time)?;
        file.sync_all()
    }
}

pub(super) fn copy(from: &Path, to: &Path, mode: Mode, written: &AtomicU64) -> io::Result<()> {
    let mut pending = vec![from.to_owned()];
    let mut pack = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path == from.join(PACKED) {
                unpack(&path, to, mode, written)?;
            } else if entry.file_type()?.is_dir() {
                let below = path.strip_prefix(from).map_err(io::Error::other)?;
                fs::create_dir_all(to.join(below))?;
                pending.push(path);
            } else {
                let item = Item::at(from, &path)?;
                if pack_it(mode, &item) {
                    pack.push((item, path));
                } else {
                    item.copy(to, File::open(path)?, written)?;
                }
            }
        }
    }
    if !pack.is_empty() {
        archive(to, &pack, written)?;
    }
    for part in fs::read_dir(to)? {
        let part = part?;
        if part.file_type()?.is_dir() {
            File::open(part.path())?.sync_all()?;
        }
    }
    File::open(to)?.sync_all()
}

fn pack_it(mode: Mode, item: &Item) -> bool {
    mode == Mode::Pack && item.path.starts_with("out") || mode == Mode::Spill && item.program()
}

fn archive(to: &Path, files: &[(Item, PathBuf)], written: &AtomicU64) -> io::Result<()> {
    let file = File::create_new(to.join(PACKED))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1));
    for (item, path) in files {
        zip.start_file(serde_json::to_string(item)?, options)
            .map_err(io::Error::other)?;
        let bytes = io::copy(&mut File::open(path)?, &mut zip)?;
        if bytes != item.size {
            return Err(io::Error::other("output changed while packing"));
        }
    }
    let file = zip.finish().map_err(io::Error::other)?;
    written.fetch_add(file.metadata()?.len(), Ordering::Relaxed);
    file.sync_all()
}

fn unpack(path: &Path, to: &Path, mode: Mode, written: &AtomicU64) -> io::Result<()> {
    let mut archive = ZipArchive::new(File::open(path)?).map_err(io::Error::other)?;
    let mut program = None;
    for i in 0..archive.len() {
        let mut input = archive.by_index(i).map_err(io::Error::other)?;
        let item: Item = serde_json::from_str(&input.name().map_err(io::Error::other)?)?;
        if !item.path.starts_with("out") || item.size != input.size() {
            return Err(io::Error::other("invalid packed output"));
        }
        if pack_it(mode, &item) {
            if program.is_none() {
                program = Some(ZipWriter::new(File::create_new(to.join(PACKED))?));
            }
            program
                .as_mut()
                .expect("open archive")
                .raw_copy_file(input)
                .map_err(io::Error::other)?;
        } else {
            item.copy(to, &mut input, written)?;
        }
    }
    if let Some(program) = program {
        let file = program.finish().map_err(io::Error::other)?;
        written.fetch_add(file.metadata()?.len(), Ordering::Relaxed);
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_units_keep_the_program_mode_time_and_matching_record() {
        let [original, packed, disk, plain] = std::array::from_fn(|_| tempfile::tempdir().unwrap());
        let program = original.path().join("out/program");
        fs::create_dir(original.path().join("out")).unwrap();
        fs::write(&program, vec![7; 32768]).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o700)).unwrap();
        fs::write(original.path().join("out/lib.rlib"), vec![1; 65536]).unwrap();
        fs::write(original.path().join("record"), "matched").unwrap();
        let written = AtomicU64::new(0);
        copy(original.path(), packed.path(), Mode::Pack, &written).unwrap();
        assert!(packed.path().join(PACKED).is_file());
        assert!(!packed.path().join("out/program").exists());
        copy(packed.path(), disk.path(), Mode::Spill, &written).unwrap();
        assert!(disk.path().join("out/lib.rlib").is_file());
        assert!(!disk.path().join("out/program").exists());
        copy(disk.path(), plain.path(), Mode::Plain, &written).unwrap();
        let restored = plain.path().join("out/program");
        assert_eq!(fs::read(&restored).unwrap(), fs::read(&program).unwrap());
        assert_eq!(
            restored.metadata().unwrap().modified().unwrap(),
            program.metadata().unwrap().modified().unwrap()
        );
        assert_eq!(
            restored.metadata().unwrap().permissions().mode() & 0o700,
            0o700
        );
        assert_eq!(fs::read(plain.path().join("record")).unwrap(), b"matched");
    }
}
