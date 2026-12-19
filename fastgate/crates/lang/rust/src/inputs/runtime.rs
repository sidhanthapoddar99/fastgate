//! Cargo supplies these variables to programs it runs. Native harnesses start outside Cargo.

use super::CargoSources;
use fastgate_base::env;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Fields in an env table can come from different files. Retain the defining
/// file of the value for a relative path even if a later file only sets force.
#[derive(Default)]
struct Variable {
    value: Option<(String, PathBuf)>,
    force: bool,
    relative: bool,
}

impl Variable {
    fn merge(&mut self, file: &Path, spec: &toml::Value) -> Result<(), String> {
        let invalid = || format!("invalid Cargo environment entry in {}", file.display());
        if let Some(text) = spec.as_str() {
            self.value = Some((text.to_owned(), file.into()));
            self.force = false;
            self.relative = false;
            return Ok(());
        }
        let table = spec.as_table().ok_or_else(invalid)?;
        if let Some(value) = table.get("value") {
            self.value = Some((value.as_str().ok_or_else(invalid)?.into(), file.into()));
        }
        if let Some(force) = table.get("force") {
            self.force = force.as_bool().ok_or_else(invalid)?;
        }
        if let Some(relative) = table.get("relative") {
            self.relative = relative.as_bool().ok_or_else(invalid)?;
        }
        Ok(())
    }

    fn resolve(self, name: &str) -> Result<String, String> {
        let (text, file) = self
            .value
            .ok_or_else(|| format!("Cargo sets no value for {name}"))?;
        if text.contains('\0') {
            return Err(format!("invalid Cargo environment value for {name}"));
        }
        if !self.relative {
            return Ok(text);
        }
        let root = file
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| format!("cannot place {name}"))?;
        root.join(text)
            .into_os_string()
            .into_string()
            .map_err(|_| format!("non-UTF-8 path for {name}"))
    }
}

/// Return only additions and forced replacements. Consult the actual launch
/// environment, including strict mode, before applying an inherited default.
pub(crate) fn additions(
    cwd: &Path,
    given: impl Fn(&str) -> Option<OsString>,
    mut visit: impl FnMut(&Path, &toml::Value) -> Result<(), String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut vars = BTreeMap::<String, Variable>::new();
    CargoSources::default().collect(cwd, &given, |file, doc| {
        visit(file, doc)?;
        if let Some(section) = doc.get("env") {
            let table = section
                .as_table()
                .ok_or_else(|| format!("invalid [env] in {}", file.display()))?;
            for (name, spec) in table {
                let key = env::fold_name(name.clone());
                if key.is_empty() || key.contains(['=', '\0']) {
                    return Err(format!("invalid environment name in {}", file.display()));
                }
                vars.entry(key).or_default().merge(file, spec)?;
            }
        }
        Ok(())
    })?;
    let mut out = BTreeMap::new();
    for (key, var) in vars {
        if key.starts_with("FASTGATE_")
            || env::LEASE_ENV_NAMES.contains(&key.as_str())
            || key == env::TEMP_CONTROL_ENV
            || (!var.force && given(&key).is_some())
        {
            continue;
        }
        out.insert(key.clone(), var.resolve(&key)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_runtime_environment_obeys_precedence_and_keeps_the_fixture_isolated() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cargo = root.join(".cargo");
        let child = root.join("child");
        std::fs::create_dir_all(&cargo).unwrap();
        std::fs::create_dir_all(child.join(".cargo")).unwrap();
        std::fs::write(
            cargo.join("config.toml"),
            r#"
[env]
FG_TEST_RUNTIME = { value = "target/fixture-runtime", relative = true }
CHOICE = "parent"
FASTGATE_LEASE = { value = "wrong", force = true }
"#,
        )
        .unwrap();
        std::fs::write(
            child.join(".cargo/config.toml"),
            "[env]\nCHOICE = 'child'\n",
        )
        .unwrap();
        let get = |k: &str| (k == "CARGO_HOME").then(|| root.join("home").into_os_string());
        let vars = additions(&child, get, |_, _| Ok(())).unwrap();
        assert_eq!(vars["CHOICE"], "child");
        assert_eq!(
            Path::new(&vars["FG_TEST_RUNTIME"]),
            root.join("target/fixture-runtime")
        );
        assert!(!vars.contains_key("FASTGATE_LEASE"));
    }
}
