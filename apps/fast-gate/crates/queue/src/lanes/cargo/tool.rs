use rustix::fd::AsRawFd;
use rustix::fs::{self, MemfdFlags, Mode, OFlags, ResolveFlags, SealFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Cargo's approved native executable, copied and sealed before it can be launched.
/// The caller gets its SHA-256 from the approved toolchain provider.
pub struct ApprovedCargo {
    pub(super) original: PathBuf,
    file: File,
}

impl ApprovedCargo {
    pub fn seal(path: &Path, digest: [u8; 32]) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(Errno::INVAL.into());
        }
        let source = fs::openat2(
            fs::CWD,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        let size = fs::fstat(&source)?;
        if fs::FileType::from_raw_mode(size.st_mode) != fs::FileType::RegularFile
            || size.st_size > 128 * 1024 * 1024
        {
            return Err(Errno::INVAL.into());
        }
        let mut bytes = Vec::new();
        File::from(source)
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if !bytes.starts_with(b"\x7fELF")
            || bytes.len() as i64 != size.st_size
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != digest
        {
            return Err(Errno::STALE.into());
        }
        let mut file = File::from(fs::memfd_create(
            c"fast-gate-cargo",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        file.write_all(&bytes)?;
        fs::fchmod(&file, Mode::RUSR | Mode::XUSR)?;
        fs::fcntl_add_seals(
            &file,
            SealFlags::SEAL | SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE,
        )?;
        Ok(Self {
            original: path.into(),
            file,
        })
    }

    pub(super) fn exec_path(&self) -> PathBuf {
        PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            self.file.as_raw_fd()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapper_called_cargo_is_not_an_approved_native_tool() {
        let parent = tempfile::tempdir().unwrap();
        let tool = parent.path().join("cargo");
        let bytes = b"#!/bin/sh\nexit 0\n";
        std::fs::write(&tool, bytes).unwrap();
        assert!(ApprovedCargo::seal(&tool, Sha256::digest(bytes).into()).is_err());
    }
}
