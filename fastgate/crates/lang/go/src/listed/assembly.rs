//! Go's assembler looks in the package folder before trying its generated
//! headers and the toolchain. A version alone cannot cover an outside include.

use super::{Listed, Package};
use crate::settings::Settings;
use fastgate_base::fs::regular;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

pub(crate) struct Sources {
    package: String,
    module: PathBuf,
    folder: PathBuf,
    name: String,
    version: String,
    sum: String,
    files: Vec<String>,
}

impl Listed {
    pub(crate) fn verify_assembly(&self, settings: &Settings) -> Result<(), String> {
        if self.assembly.is_empty() {
            return Ok(());
        }
        if let Some(why) = settings.unlisted() {
            return Err(why);
        }
        let cache = Path::new(settings.get("GOMODCACHE"));
        let manifest = Path::new(settings.get("GOMOD"));
        if !manifest.is_absolute() || !cache.is_absolute() {
            return Err("cannot place Go's assembly modules".into());
        }
        let sums = read(&manifest.with_extension("sum"), 16 << 20)?;
        let sums: BTreeSet<_> = sums.lines().collect();
        for source in &self.assembly {
            source
                .check(cache, &sums)
                .map_err(|why| format!("`{}` builds assembly: {why}", source.package))?;
        }
        Ok(())
    }
}

impl Sources {
    pub(super) fn of(package: &Package) -> Option<Self> {
        if !package.has("SFiles")
            || package.has("CgoFiles")
            || package.has("SwigFiles")
            || package.has("SwigCXXFiles")
        {
            return None;
        }
        let module = package.module.as_ref()?;
        let (name, version, sum) = module.pinned()?;
        let files: Vec<String> =
            serde_json::from_value(package.files.get("SFiles")?.clone()).ok()?;
        Some(Self {
            package: package.import_path.clone(),
            module: module.folder().to_owned(),
            folder: package.dir.clone(),
            name: name.into(),
            version: version.into(),
            sum: sum.into(),
            files,
        })
    }

    pub(super) fn release(&self) -> String {
        format!("{} {} {}", self.name, self.version, self.sum)
    }

    pub(crate) fn files(self) -> Vec<PathBuf> {
        self.files
            .iter()
            .map(|name| self.folder.join(name))
            .collect()
    }

    fn check(&self, cache: &Path, sums: &BTreeSet<&str>) -> Result<(), String> {
        if !sums.contains(self.release().as_str()) {
            return Err("go.sum does not verify the module".into());
        }
        let expected = cache.join(escaped(&format!("{}@{}", self.name, self.version)));
        let local = self.folder.strip_prefix(&self.module).ok();
        if self.module != expected
            || !expected.starts_with(cache)
            || !local.is_some_and(plain)
            || fastgate_base::path::canonical(&self.folder).ok().as_ref() != Some(&self.folder)
        {
            return Err("the package is outside its pinned module".into());
        }
        for name in &self.files {
            if !plain(Path::new(name)) || name.contains('/') || !name.ends_with(".s") {
                return Err(format!("unknown assembly input `{name}`"));
            }
            let source = read(&self.folder.join(name), 8 << 20)?;
            for line in source.lines() {
                if let Some(header) = include(line)? {
                    self.header(header)?;
                }
            }
        }
        Ok(())
    }

    /// Go generates go_asm.h from the package. The other headers belong to the
    /// pinned toolchain. Even a dangling package link could shadow either one.
    fn header(&self, name: &str) -> Result<(), String> {
        if matches!(
            name,
            "textflag.h" | "funcdata.h" | "go_asm.h" | "asm_amd64.h"
        ) && std::fs::symlink_metadata(self.folder.join(name))
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        Err(format!("cannot verify included header `{name}`"))
    }
}

/// A quoted token in a macro definition could become an include later.
/// Accept it only as a complete literal directive. Never decode an escape.
fn include(line: &str) -> Result<Option<&str>, String> {
    let code = line
        .split_once("//")
        .map_or(line, |(before, _)| before)
        .trim();
    if code.contains("/*") {
        return Err("an assembly block comment makes the include scan uncertain".into());
    }
    let directive = code
        .strip_prefix('#')
        .map(str::trim_start)
        .and_then(|s| s.strip_prefix("include"));
    if let Some(name) = directive {
        return name
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .map(Some)
            .ok_or_else(|| "unresolved assembly include".to_owned());
    }
    if code.contains(['"', '`']) {
        return Err("an assembly macro may supply an include path".into());
    }
    Ok(None)
}

fn read(path: &Path, limit: usize) -> Result<String, String> {
    if !fastgate_base::forbidden(path)
        && let Ok(Some(bytes)) = regular::read(path, limit)
        && let Ok(source) = String::from_utf8(bytes)
    {
        return Ok(source);
    }
    Err(format!("cannot read assembly input `{}`", path.display()))
}

fn plain(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Go stores uppercase letters as an exclamation mark and a lowercase letter.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_uppercase() {
            out.push('!');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}
