//! The package information shared by Go's pass, reads table and runner. Import paths
//! are graph edges, never names of files in the package's folder.

use crate::wide::source::Source;
use serde::{Deserialize, Deserializer};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub(crate) struct Package {
    pub(crate) import_path: String,
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    pub(crate) standard: bool,
    pub(crate) module: Option<Module>,
    pub(crate) imports: Vec<String>,
    pub(crate) test_imports: Vec<String>,
    #[serde(rename = "XTestImports")]
    pub(crate) x_test_imports: Vec<String>,
    pub(crate) embed_patterns: Vec<String>,
    pub(crate) test_embed_patterns: Vec<String>,
    #[serde(rename = "XTestEmbedPatterns")]
    pub(crate) x_test_embed_patterns: Vec<String>,
    #[serde(flatten, deserialize_with = "file_lists")]
    pub(super) files: Option<FileLists>,
    #[serde(skip)]
    pub(crate) source: OnceCell<Source>,
}

type FileLists = BTreeMap<String, Vec<String>>;

/// Keep a malformed file list distinct from a package that could not be decoded.
fn file_lists<'de, D: Deserializer<'de>>(fields: D) -> Result<Option<FileLists>, D::Error> {
    Ok(FileLists::deserialize(fields).ok())
}

impl Package {
    pub(crate) fn read(printed: &str) -> Result<Vec<Self>, String> {
        serde_json::Deserializer::from_str(printed)
            .into_iter::<Self>()
            .map(|package| {
                let package = package.map_err(|why| {
                    format!("`go list` printed something else than packages: {why}")
                })?;
                if package.files.is_none() {
                    return Err("`go list` gave a package's files in an unknown form".to_owned());
                }
                Ok(package)
            })
            .collect()
    }

    pub(crate) fn own(&self) -> bool {
        match &self.module {
            None => !self.standard,
            Some(module) => module.own(),
        }
    }

    pub(crate) fn names(&self, list: &str) -> &[String] {
        self.files
            .as_ref()
            .and_then(|files| files.get(list))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn has(&self, list: &str) -> bool {
        !self.names(list).is_empty()
    }

    pub(crate) fn calls_c(&self) -> bool {
        self.has("CgoFiles") || self.has("SwigFiles") || self.has("SwigCXXFiles")
    }

    /// Whether this package or its same-package / external tests declare or match `//go:embed`.
    pub(crate) fn has_embeds(&self) -> bool {
        !self.embed_patterns.is_empty()
            || !self.test_embed_patterns.is_empty()
            || !self.x_test_embed_patterns.is_empty()
            || self.has("EmbedFiles")
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub(crate) struct Module {
    path: String,
    main: bool,
    dir: PathBuf,
    /// The module's own file of settings, empty where Go read none.
    go_mod: PathBuf,
    version: String,
    sum: String,
    replace: Option<Box<Module>>,
}

impl Module {
    /// Whether the code is the person's own, so it can change: a module of the workspace, or one
    /// that a local folder replaces.
    pub(crate) fn own(&self) -> bool {
        let local = |by: &Module| by.version.is_empty();
        self.main || self.replace.as_deref().is_some_and(local)
    }

    /// The release that Go chose. A `go.work`, or another module that it names, can raise or
    /// replace it while this module's own `go.mod` stays as it is.
    pub(crate) fn release(&self) -> String {
        let name = |module: &Module| format!("{}@{}", module.path, module.version);
        let by = self.replace.as_deref().map(name);
        [Some(name(self)), by]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" => ")
    }

    /// An unreplaced release with the checksum Go obtained for its archive.
    pub(crate) fn pinned(&self) -> Option<(&str, &str, &str)> {
        if self.main || self.replace.is_some() || self.version.is_empty() {
            return None;
        }
        let hash = self.sum.strip_prefix("h1:")?.strip_suffix('=')?;
        (hash.len() == 43
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b)))
        .then_some((&self.path, &self.version, &self.sum))
    }

    pub(crate) fn folder(&self) -> &Path {
        self.replace
            .as_deref()
            .filter(|by| by.version.is_empty() && !by.dir.as_os_str().is_empty())
            .map_or(self.dir.as_path(), |by| by.dir.as_path())
    }

    /// The `go.mod` that Go read for the module, which sets the language version and the runtime
    /// settings its code builds with.
    pub(crate) fn go_mod(&self) -> Option<&Path> {
        let replaced = self
            .replace
            .as_deref()
            .filter(|by| by.version.is_empty())
            .and_then(|by| Some(by.go_mod.as_path()).filter(|p| !p.as_os_str().is_empty()));
        replaced.or_else(|| Some(self.go_mod.as_path()).filter(|path| !path.as_os_str().is_empty()))
    }
}
