//! A Go cache supplied in the target or inherited environment stays under the project's control,
//! the trimpath choice, and the folder Go links test programs in.

pub(crate) mod headers;
pub(crate) mod temp;
pub mod trimpath;

use fastgate_diag::{Diagnostic, codes::run as code};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

const KEY: &str = "GOCACHE";

#[derive(Clone, Copy)]
pub enum Source {
    Target,
    Inherited,
    Shared,
}

impl Source {
    pub fn of(env: &BTreeMap<String, String>) -> Self {
        match env.get(KEY) {
            Some(value) if value.is_empty() => Self::Shared,
            Some(_) => Self::Target,
            None if std::env::var_os(KEY).is_some_and(|value| !value.is_empty()) => Self::Inherited,
            None => Self::Shared,
        }
    }

    pub fn disk_path(cwd: &Path, env: &BTreeMap<String, String>) -> Option<PathBuf> {
        env.get(KEY)
            .map(OsString::from)
            .or_else(|| std::env::var_os(KEY))
            .filter(|value| !value.is_empty() && value != "off")
            .map(|path| cwd.join(path))
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Target => "Go build cache uses GOCACHE from the target environment",
            Self::Inherited => "Go build cache uses inherited GOCACHE",
            Self::Shared => "Go build cache uses the project's shared fastgate home cache",
        }
    }

    pub(crate) fn apply(
        self,
        env: &mut BTreeMap<String, String>,
        shared: &dyn Fn() -> fastgate_diag::Result<PathBuf>,
    ) -> fastgate_diag::Result<()> {
        if let Self::Shared = self {
            let path = shared()?.into_os_string().into_string().map_err(|_| {
                Diagnostic::error(
                    &code::CANNOT_START,
                    "the shared Go cache path cannot be passed to Go as text",
                )
                .boxed()
            })?;
            env.insert(KEY.into(), path);
        }
        Ok(())
    }
}
