//! Apply the logical checkout mapping to both the key and the launched recipe.

use crate::Unkeyable;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Component, Path},
};

pub(super) struct Checkout<'a> {
    physical: &'a Path,
    logical: &'a Path,
}

impl<'a> Checkout<'a> {
    pub(super) fn new(physical: &'a Path, logical: &'a Path) -> Result<Self, Unkeyable> {
        if !physical.is_absolute()
            || physical == Path::new("/")
            || physical
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(Unkeyable("the recipe has an invalid checkout path".into()));
        }
        Ok(Self { physical, logical })
    }

    pub(super) fn argument(&self, arg: &OsStr) -> Result<OsString, Unkeyable> {
        for flag in ["--manifest-path=", "--target-dir="] {
            if let Some(path) = arg.to_str().and_then(|arg| arg.strip_prefix(flag)) {
                let mut normalized = OsString::from(flag);
                normalized.push(self.path(OsStr::new(path))?);
                return Ok(normalized);
            }
        }
        self.path(arg)
    }

    pub(super) fn environment(
        &self,
        values: &BTreeMap<OsString, OsString>,
    ) -> Result<BTreeMap<OsString, OsString>, Unkeyable> {
        values
            .iter()
            .map(|(key, value)| Ok((key.clone(), self.variable(key, value)?)))
            .collect()
    }

    fn variable(&self, key: &OsStr, value: &OsStr) -> Result<OsString, Unkeyable> {
        match key.to_str().unwrap_or_default() {
            "PATH" => {
                let paths = std::env::split_paths(value)
                    .map(|path| self.path(path.as_os_str()))
                    .collect::<Result<Vec<_>, _>>()?;
                std::env::join_paths(paths).map_err(|_| {
                    Unkeyable("the logical command search path could not be encoded".into())
                })
            }
            "CARGO"
            | "CARGO_HOME"
            | "CARGO_MANIFEST_DIR"
            | "CARGO_MANIFEST_PATH"
            | "CARGO_TARGET_DIR"
            | "CARGO_BUILD_TARGET_DIR"
            | "CARGO_BUILD_BUILD_DIR"
            | "CARGO_TARGET_TMPDIR"
            | "OUT_DIR" => self.path(value),
            name if name.starts_with("CARGO_BIN_EXE_") => self.path(value),
            _ => Ok(value.to_owned()),
        }
    }

    fn path(&self, value: &OsStr) -> Result<OsString, Unkeyable> {
        let Ok(relative) = Path::new(value).strip_prefix(self.physical) else {
            return Ok(value.to_owned());
        };
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
            || fast_gate_observe::forbidden(relative)
        {
            return Err(Unkeyable(
                "a recipe path escapes the protected checkout".into(),
            ));
        }
        Ok(self.logical.join(relative).into_os_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_path_operands_are_remapped_at_component_boundaries() {
        let mapping = Checkout::new(Path::new("/slot/one"), Path::new("/source")).unwrap();
        let request = BTreeMap::from([
            ("CARGO_MANIFEST_DIR".into(), "/slot/one/components".into()),
            (
                "CARGO_PKG_DESCRIPTION".into(),
                "/slot/one/kept-as-text".into(),
            ),
            ("CARGO_TARGET_DIR".into(), "/slot/one-more/target".into()),
            ("OUT_DIR".into(), "/slot/one/target/build/output".into()),
            ("PATH".into(), "/slot/one/bin::/usr/bin".into()),
        ]);
        let actual = mapping.environment(&request).unwrap();
        let value = |key| actual.get(OsStr::new(key)).unwrap();
        assert_eq!(value("CARGO_MANIFEST_DIR"), "/source/components");
        assert_eq!(value("CARGO_PKG_DESCRIPTION"), "/slot/one/kept-as-text");
        assert_eq!(value("CARGO_TARGET_DIR"), "/slot/one-more/target");
        assert_eq!(value("OUT_DIR"), "/source/target/build/output");
        assert_eq!(value("PATH"), "/source/bin::/usr/bin");
        assert_eq!(
            mapping
                .argument(OsStr::new("--manifest-path=/slot/one/Cargo.toml"))
                .unwrap(),
            "--manifest-path=/source/Cargo.toml"
        );
        assert!(
            mapping
                .argument(OsStr::new("/slot/one/../outside"))
                .is_err()
        );
    }
}
