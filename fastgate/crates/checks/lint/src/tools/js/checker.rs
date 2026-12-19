//! Which program checks a `tsc` target: `bun check` whenever Bun 1.5 or later can be found for
//! the project, its pin first and then `PATH`, and tsc otherwise, with a line that says why. A
//! setup that neither can check right stops the unit.

use crate::tools::chains;
use fastgate_workspace::check::{Tool, Unit};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The first Bun whose `bun check` keeps state and proves what it checked.
const FIRST: (u64, u64, u64) = (1, 5, 0);

/// What checks a `tsc` unit.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// `bun check`, as this unit, with notes where its parity with tsc is weakest.
    Bun { unit: Unit, notes: Vec<String> },
    /// tsc, and why when the project did not ask for it.
    Tsc(Option<String>),
    /// Neither: a setup whose errors only a patched compiler reports.
    Stop(String),
}

/// What the tsconfig chain says that decides the checker.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Setup {
    /// A `compilerOptions.plugins` entry with `transform`, which only a patched compiler runs.
    pub transform: bool,
    /// `contentMappers`, which run code from `node_modules`.
    pub mappers: bool,
    /// The project's own `references`.
    pub references: bool,
    /// The nearest explicit `strict`.
    pub strict: Option<bool>,
}

/// Chooses the checker of `unit`, a `tsc` unit, in the project at `root`.
pub fn choose(unit: &Unit, root: &Path) -> Choice {
    let cwd = unit.cwd(root);
    let setup = match setup(unit, &cwd) {
        Ok(setup) => setup,
        Err(why) => return Choice::Tsc(Some(format!("could not read its tsconfig ({why})"))),
    };
    if setup.transform {
        return if patched(&cwd, root) {
            Choice::Tsc(Some(
                "a transform plugin needs the project's patched tsc".into(),
            ))
        } else {
            Choice::Stop(
                "a transform plugin in tsconfig needs a patched TypeScript, and neither bun check \
                 nor TypeScript 7's tsc runs one"
                    .into(),
            )
        };
    }
    if let Some(why) = refused_setup(&setup, &cwd, root) {
        return Choice::Tsc(Some(why));
    }
    let (bun, version) = match found(&cwd) {
        Ok(found) => found,
        Err(why) => {
            return Choice::Tsc(Some(format!(
                "{why}; install Bun 1.5 or later to check with bun check"
            )));
        }
    };
    if let Some(pin) = pin(&cwd, root)
        && pin != version
    {
        return Choice::Tsc(Some(format!(
            "the project pins Bun {pin}, and the Bun found is {version}"
        )));
    }
    if triple(&version).is_none_or(|found| found < FIRST) {
        return Choice::Tsc(Some(format!(
            "Bun {version} has no bun check with kept state; install Bun 1.5 or later"
        )));
    }
    let mut notes = Vec::new();
    if let (Some(project), Some(bun)) = (installed_typescript(&cwd, root), bun_typescript(&bun))
        && minor(&project) != minor(&bun)
    {
        notes.push(format!(
            "bun check follows TypeScript {bun}, and the project installs {project}"
        ));
    }
    if setup.strict == Some(false) {
        notes.push("strict is off, where bun check's parity with tsc is weakest".into());
    }
    let mut checked = unit.clone();
    checked.tool = Tool::BunCheck;
    checked.launcher = Vec::new();
    checked.executable = bun.to_str().map(str::to_owned);
    checked.version = version;
    Choice::Bun {
        unit: checked,
        notes,
    }
}

/// Why the setup keeps the unit on tsc, if it does.
fn refused_setup(setup: &Setup, cwd: &Path, root: &Path) -> Option<String> {
    if pnp(cwd, root) {
        return Some(
            "the project uses Yarn Plug'n'Play, and bun check finds packages only in \
             node_modules (set nodeLinker: node-modules in .yarnrc.yml)"
                .into(),
        );
    }
    if setup.references {
        return Some("its tsconfig has references, whose coverage bun check cannot prove".into());
    }
    if setup.mappers {
        return Some("its tsconfig has contentMappers, which run code from node_modules".into());
    }
    None
}

/// Reads the unit's tsconfig and the configs it extends.
pub(crate) fn setup(unit: &Unit, cwd: &Path) -> Result<Setup, String> {
    let project = match &unit.project_file {
        Some(file) => cwd.join(file),
        None => cwd
            .ancestors()
            .map(|dir| dir.join("tsconfig.json"))
            .find(|file| file.is_file())
            .ok_or("no tsconfig.json")?,
    };
    let mut chain = chains::Chain::default();
    chains::extended(Tool::Tsc, &project, true, &mut chain)?;
    let mut setup = Setup::default();
    // The project's own options win, then the configs it extends, nearest first.
    for (at, path) in std::iter::once(&project).chain(&chain.used).enumerate() {
        let text = chains::read(path)?.ok_or("a config in the chain is missing")?;
        read(&text, at == 0, &mut setup)?;
    }
    Ok(setup)
}

/// Adds what one config says. `own` is the project's file, whose `references` count.
pub(crate) fn read(text: &str, own: bool, setup: &mut Setup) -> Result<(), String> {
    use jsonc_parser::JsonValue;
    let doc = jsonc_parser::parse_to_value(text, &Default::default())
        .map_err(|_| "an invalid tsconfig")?;
    let Some(JsonValue::Object(doc)) = doc else {
        return Err("an invalid tsconfig".into());
    };
    if own && let Some(JsonValue::Array(references)) = doc.get("references") {
        setup.references |= !references.is_empty();
    }
    let Some(options) = doc.get_object("compilerOptions") else {
        return Ok(());
    };
    if let Some(JsonValue::Array(plugins)) = options.get("plugins") {
        let transform = |plugin: &JsonValue<'_>| matches!(plugin, JsonValue::Object(plugin) if plugin.get("transform").is_some());
        setup.transform |= plugins.iter().any(transform);
    }
    setup.mappers |= options.get("contentMappers").is_some();
    if setup.strict.is_none()
        && let Some(JsonValue::Boolean(strict)) = options.get("strict")
    {
        setup.strict = Some(*strict);
    }
    Ok(())
}

/// The folders from `cwd` up to `root`, both included.
fn upward<'a>(cwd: &'a Path, root: &'a Path) -> impl Iterator<Item = &'a Path> {
    cwd.ancestors().take_while(move |dir| dir.starts_with(root))
}

/// Whether Yarn's Plug'n'Play resolves the project's packages.
fn pnp(cwd: &Path, root: &Path) -> bool {
    upward(cwd, root).any(|dir| {
        dir.join(".pnp.cjs").is_file()
            || dir.join(".pnp.js").is_file()
            || std::fs::read_to_string(dir.join(".yarnrc.yml"))
                .is_ok_and(|text| text.lines().any(|line| line.trim() == "nodeLinker: pnp"))
    })
}

/// Whether the project's installed tsc carries ts-patch.
fn patched(cwd: &Path, root: &Path) -> bool {
    upward(cwd, root).any(|dir| {
        let tsc = dir.join("node_modules/typescript/lib/tsc.js");
        std::fs::read(tsc).is_ok_and(|bytes| bytes.windows(8).any(|w| w == b"ts-patch"))
    })
}

/// The Bun version the project pins, from the nearest place that names one.
pub(crate) fn pin(cwd: &Path, root: &Path) -> Option<String> {
    for dir in upward(cwd, root) {
        if let Ok(text) = std::fs::read_to_string(dir.join(".bun-version")) {
            return Some(text.trim().trim_start_matches('v').to_owned());
        }
        if let Ok(text) = std::fs::read_to_string(dir.join(".tool-versions")) {
            let line = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("bun "));
            if let Some(version) = line {
                return Some(version.trim().to_owned());
            }
        }
        for name in ["mise.toml", ".mise.toml"] {
            let Ok(text) = std::fs::read_to_string(dir.join(name)) else {
                continue;
            };
            let value = text.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == "bun").then(|| value.trim().trim_matches('"').to_owned())
            });
            if value.is_some() {
                return value;
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("package.json"))
            && let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(version) = manifest["packageManager"]
                .as_str()
                .and_then(|named| named.strip_prefix("bun@"))
        {
            return Some(version.split('+').next().unwrap_or(version).to_owned());
        }
    }
    None
}

/// The `bun` on `PATH` and the version it prints, asked in the unit's folder so that a shim follows
/// the project's pin.
fn found(cwd: &Path) -> Result<(PathBuf, String), String> {
    let name = if cfg!(windows) { "bun.exe" } else { "bun" };
    let path = std::env::var_os("PATH").ok_or("no PATH")?;
    let bun = std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
        .ok_or("no Bun on PATH")?;
    let out = Command::new(&bun)
        .arg("--version")
        .current_dir(cwd)
        .output()
        .map_err(|_| "Bun did not start")?;
    let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || triple(&version).is_none() {
        return Err("Bun printed no version".into());
    }
    Ok((bun, version))
}

/// The TypeScript version Bun follows, asked in an empty folder, so no project file is read.
fn bun_typescript(bun: &Path) -> Option<String> {
    let empty = super::bun_state::Throwaway::new().ok()?;
    let out = Command::new(bun)
        .args(["-p", "process.versions.typescript"])
        .current_dir(empty.path())
        .output()
        .ok()?;
    let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && triple(&version).is_some()).then_some(version)
}

/// The version of the `typescript` package the project installs.
fn installed_typescript(cwd: &Path, root: &Path) -> Option<String> {
    upward(cwd, root).find_map(|dir| {
        let text =
            std::fs::read_to_string(dir.join("node_modules/typescript/package.json")).ok()?;
        let manifest: serde_json::Value = serde_json::from_str(&text).ok()?;
        manifest["version"].as_str().map(str::to_owned)
    })
}

/// `1.5.0` as numbers; a suffix such as `-canary` is left off.
fn triple(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn minor(version: &str) -> Option<(u64, u64)> {
    triple(version).map(|(major, minor, _)| (major, minor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(texts: &[&str]) -> Setup {
        let mut setup = Setup::default();
        for (at, text) in texts.iter().enumerate() {
            read(text, at == 0, &mut setup).expect("a tsconfig");
        }
        setup
    }

    #[test]
    fn the_tsconfig_chain_says_what_keeps_a_unit_on_tsc() {
        let transform = said(&[r#"{ "compilerOptions": { "plugins": [{ "transform": "x" }] } }"#]);
        assert!(transform.transform);
        let service = said(&[r#"{ "compilerOptions": { "plugins": [{ "name": "x" }] } }"#]);
        assert!(
            !service.transform,
            "a language service plugin changes no error"
        );
        assert!(said(&[r#"{ "references": [{ "path": "a" }] }"#]).references);
        assert!(!said(&["{}", r#"{ "references": [{ "path": "a" }] }"#]).references);
        assert!(said(&[r#"{ "compilerOptions": { "contentMappers": [] } }"#]).mappers);
        let strict = said(&[
            r#"{ "compilerOptions": { "strict": false } }"#,
            r#"{ "compilerOptions": { "strict": true } }"#,
        ]);
        assert_eq!(strict.strict, Some(false), "the project's own option wins");
    }

    #[test]
    fn the_nearest_pin_names_the_bun_version() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        let web = root.join("web");
        std::fs::create_dir(&web).expect("web");
        assert_eq!(pin(&web, root), None);
        std::fs::write(
            root.join("package.json"),
            r#"{"packageManager":"bun@1.5.0+sha.1"}"#,
        )
        .expect("a manifest");
        assert_eq!(pin(&web, root).as_deref(), Some("1.5.0"));
        std::fs::write(root.join(".tool-versions"), "nodejs 24\nbun 1.5.1\n").expect("asdf");
        assert_eq!(pin(&web, root).as_deref(), Some("1.5.1"));
        std::fs::write(web.join("mise.toml"), "[tools]\nbun = \"1.5.2\"\n").expect("mise");
        assert_eq!(pin(&web, root).as_deref(), Some("1.5.2"));
        std::fs::write(web.join(".bun-version"), "1.5.3\n").expect("a pin");
        assert_eq!(pin(&web, root).as_deref(), Some("1.5.3"));
    }

    #[test]
    fn yarn_plug_n_play_and_a_patched_tsc_are_found_up_to_the_root() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        let web = root.join("web");
        std::fs::create_dir(&web).expect("web");
        assert!(!pnp(&web, root));
        std::fs::write(root.join(".pnp.cjs"), "").expect("pnp");
        assert!(pnp(&web, root));
        assert!(!patched(&web, root));
        std::fs::create_dir_all(root.join("node_modules/typescript/lib")).expect("typescript");
        std::fs::write(
            root.join("node_modules/typescript/lib/tsc.js"),
            "/* ts-patch */",
        )
        .expect("tsc");
        assert!(patched(&web, root));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(triple("1.4.5") < Some(FIRST));
        assert!(triple("1.5.0") >= Some(FIRST));
        assert!(triple("1.10.0-canary.1") > Some(FIRST));
        assert_eq!(triple("one"), None);
        assert_ne!(minor("7.0.2"), minor("7.1.0"));
    }
}
