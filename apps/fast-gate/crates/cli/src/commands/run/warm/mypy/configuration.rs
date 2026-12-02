//! A daemon can retain plugin code that mypy's incremental config check does not watch.

use super::super::identity::{self, Inputs};
use fast_gate_lint::{Unit, inputs};
use std::io;
use std::path::Path;

pub(super) fn track(unit: &Unit, root: &Path, evidence: &mut Inputs) -> io::Result<()> {
    let paths = inputs::configs::resolve(unit, root, &[]).map_err(io::Error::other)?;
    for name in paths {
        let file = root.join(name);
        evidence.file(&file)?;
        if let Some(config) = identity::read(&file)?
            && has_plugins(&file, &config)?
        {
            return Err(io::Error::other(
                "warm mypy cannot verify the inputs of configured plugins",
            ));
        }
    }
    Ok(())
}

fn has_plugins(path: &Path, config: &str) -> io::Result<bool> {
    if path.extension().is_some_and(|ext| ext == "toml") {
        let document = config.parse::<toml::Table>().map_err(io::Error::other)?;
        return Ok(document
            .get("tool")
            .and_then(|tool| tool.get("mypy"))
            .is_some_and(|mypy| mypy.get("plugins").is_some()));
    }
    Ok(config.lines().any(|line| {
        line.split_once(['=', ':'])
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("plugins"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_mypy_refuses_configured_plugins() {
        assert!(has_plugins(Path::new("mypy.ini"), "[mypy]\nplugins = local.py").unwrap());
        assert!(has_plugins(Path::new("mypy.ini"), "[mypy]\nplugins =\n    local.py").unwrap());
        assert!(
            has_plugins(
                Path::new("pyproject.toml"),
                "[tool.mypy]\nplugins = ['local.py']"
            )
            .unwrap()
        );
        assert!(
            !has_plugins(
                Path::new("pyproject.toml"),
                "[tool.other]\nplugins = ['unrelated.py']"
            )
            .unwrap()
        );
    }
}
