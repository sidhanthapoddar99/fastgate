//! Keep native build paths unchanged.

use crate::platform::PlatformLibdir;
use camino::{Utf8Path, Utf8PathBuf};

/// Identity map for live builds.
#[derive(Clone, Debug, Default)]
pub struct PathMapper {
    libdir: LibdirMapper,
}

impl PathMapper {
    /// Creates an identity map.
    pub fn noop() -> Self {
        Self::default()
    }

    pub(crate) fn libdir_mapper(&self) -> &LibdirMapper {
        &self.libdir
    }

    pub(crate) fn new_target_dir(&self) -> Option<&Utf8Path> {
        None
    }

    pub(crate) fn new_build_dir(&self) -> Option<&Utf8Path> {
        None
    }

    pub(crate) fn map_build_path(&self, path: Utf8PathBuf) -> Utf8PathBuf {
        path
    }

    pub(crate) fn map_cwd(&self, path: Utf8PathBuf) -> Utf8PathBuf {
        path
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LibdirMapper {
    pub(crate) host: PlatformLibdirMapper,
    pub(crate) target: PlatformLibdirMapper,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PlatformLibdirMapper;

impl PlatformLibdirMapper {
    pub(crate) fn map(&self, original: &PlatformLibdir) -> PlatformLibdir {
        original.clone()
    }
}
