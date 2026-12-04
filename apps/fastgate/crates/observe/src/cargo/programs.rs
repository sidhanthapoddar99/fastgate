//! The executable identities that can contribute to Cargo's recorded lineage.

use super::{Image, image};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Program {
    Cargo,
    CargoClippy,
    Rustc,
    ClippyDriver,
}

#[derive(Clone)]
pub(crate) struct Programs(Vec<Pinned>);

#[derive(Clone)]
struct Pinned {
    program: Program,
    path: PathBuf,
    image: Image,
}

impl Programs {
    pub(super) fn capture(cargo: PathBuf) -> io::Result<Self> {
        let mut pinned = Vec::with_capacity(4);
        for (program, path) in [
            (Program::CargoClippy, cargo.with_file_name("cargo-clippy")),
            (Program::Rustc, cargo.with_file_name("rustc")),
            (Program::ClippyDriver, cargo.with_file_name("clippy-driver")),
            (Program::Cargo, cargo),
        ] {
            match image(&path, true) {
                Ok(image) => pinned.push(Pinned {
                    program,
                    path,
                    image,
                }),
                Err(why) if program != Program::Cargo && why.kind() == io::ErrorKind::NotFound => {}
                Err(why) => return Err(why),
            }
        }
        Ok(Self(pinned))
    }

    pub(crate) fn matching(&self, path: &Path) -> Option<Program> {
        self.0
            .iter()
            .find(|pin| pin.path == path)
            .map(|pin| pin.program)
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        for pin in &self.0 {
            let after = image(&pin.path, false).map_err(|why| {
                format!(
                    "could not resample pinned executable {}: {why}",
                    pin.path.display()
                )
            })?;
            if after != pin.image {
                let changed = if after.inode != pin.image.inode {
                    "identity"
                } else {
                    "ctime"
                };
                return Err(format!(
                    "pinned executable {} changed {changed}",
                    pin.path.display()
                ));
            }
        }
        Ok(())
    }
}
