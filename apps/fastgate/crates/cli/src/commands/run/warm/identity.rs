//! File evidence used to keep a scope bound to the installed tool and its startup inputs.

use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Inputs(Sha256);

impl Inputs {
    pub(super) fn field(&mut self, value: impl AsRef<OsStr>) {
        let value = value.as_ref().as_encoded_bytes();
        self.0.update(value.len().to_le_bytes());
        self.0.update(value);
    }

    pub(super) fn file(&mut self, path: &Path) -> io::Result<()> {
        self.field(path);
        match path.canonicalize() {
            Ok(resolved) => {
                let info = resolved.metadata()?;
                self.field(&resolved);
                self.stamp(&info)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.field("missing");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn stamp(&mut self, info: &Metadata) -> io::Result<()> {
        use std::fmt::Write;
        if !info.is_file() {
            return Err(io::Error::other("a warm tool input is not a regular file"));
        }
        let mut stamp = String::new();
        write!(
            stamp,
            "{}:{}:{}:{}:{}:{}:{}:{}",
            info.dev(),
            info.ino(),
            info.mode(),
            info.size(),
            info.mtime(),
            info.mtime_nsec(),
            info.ctime(),
            info.ctime_nsec(),
        )
        .expect("writing to a string");
        self.field(stamp);
        Ok(())
    }

    pub(super) fn program(
        &mut self,
        cwd: &Path,
        name: &str,
        path: Option<&OsStr>,
    ) -> io::Result<(PathBuf, PathBuf)> {
        let program = program(cwd, name, path)?;
        self.file(&program)?;
        let installed = program.canonicalize()?;
        Ok((program, installed))
    }

    pub(super) fn finish(self) -> String {
        use std::fmt::Write;
        let mut result = String::with_capacity(64);
        for byte in self.0.finalize() {
            write!(result, "{byte:02x}").expect("writing to a string");
        }
        result
    }
}

pub(in crate::commands) fn program(
    cwd: &Path,
    name: &str,
    path: Option<&OsStr>,
) -> io::Result<PathBuf> {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    let executable = |file: &PathBuf| {
        file.is_file() && accessat(CWD, file, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
    };
    if name.contains('/') {
        let file = cwd.join(name);
        if executable(&file) {
            return Ok(file);
        }
    } else if let Some(file) = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| cwd.join(dir).join(name))
        .find(executable)
    {
        return Ok(file);
    }
    Err(io::Error::other(
        "the tool executable could not be resolved",
    ))
}

pub(super) fn read(path: &Path) -> io::Result<Option<String>> {
    use rustix::fs::{Mode, OFlags, open};
    const LIMIT: u64 = 256 * 1024;
    let file = match open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("a warm tool input is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other(
            "a warm tool input exceeded its size limit",
        ));
    }
    String::from_utf8(bytes).map(Some).map_err(io::Error::other)
}

pub(super) fn inherited(key: &str) -> Option<OsString> {
    std::env::var_os(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn identity(cwd: &Path, version: &str) -> String {
        let mut inputs = Inputs::default();
        inputs
            .program(cwd, "python", Some(cwd.as_os_str()))
            .unwrap();
        inputs.field(version);
        inputs.finish()
    }

    #[test]
    fn executable_and_tool_version_changes_invalidate_the_identity() {
        let folder = tempfile::tempdir().unwrap();
        let executable = folder.path().join("python");
        std::fs::write(&executable, b"version one").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let original = identity(folder.path(), "1.14");
        assert_eq!(original, identity(folder.path(), "1.14"));
        assert_ne!(original, identity(folder.path(), "1.15"));
        std::fs::write(&executable, b"new executable bytes").unwrap();
        assert_ne!(original, identity(folder.path(), "1.14"));
    }
}
