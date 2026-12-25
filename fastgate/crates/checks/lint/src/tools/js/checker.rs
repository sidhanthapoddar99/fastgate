//! Which program checks a `tsc` target: `bun check` whenever Bun 1.5 or later can be found for
//! the project, its pin first and then `PATH`, and tsc otherwise, with a line that says why. A
//! setup that neither can check right stops the unit.

use crate::run::launch::{program, told};
use crate::tools::chains;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// How long Bun may take to print a version, for a shim that resolves it or a slow first start.
const PATIENCE: Duration = Duration::from_secs(5);

/// The first Bun whose `bun check` keeps state and proves what it checked.
const FIRST: (u64, u64, u64) = (1, 5, 0);

/// What checks a `tsc` unit.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// `bun check`, as this unit, with notes where its parity with tsc is weakest, and where the
    /// Bun came from: the pin file that names its version, or `PATH`.
    Bun {
        unit: Box<Unit>,
        notes: Vec<String>,
        from: String,
    },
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
    /// The nearest explicit `composite`.
    pub composite: Option<bool>,
}

/// Chooses the checker of `unit`, a `tsc` unit, in the project at `root`. A project that keeps
/// tsc still stops on a transform plugin that the unit's own tsc cannot run.
pub fn choose(unit: &Unit, root: &Path, keeps_tsc: bool) -> Choice {
    let cwd = unit.cwd(root);
    let setup = match setup(unit, &cwd) {
        Ok(setup) => setup,
        Err(_) if keeps_tsc => return Choice::Tsc(None),
        Err(why) => return Choice::Tsc(Some(format!("could not read its tsconfig ({why})"))),
    };
    if setup.transform {
        return if !patched(unit, root) {
            Choice::Stop(
                "a transform plugin in tsconfig needs a patched TypeScript, and the tsc this \
                 target runs is not one; neither is bun check"
                    .into(),
            )
        } else if keeps_tsc {
            Choice::Tsc(None)
        } else {
            Choice::Tsc(Some(
                "a transform plugin needs the project's patched tsc".into(),
            ))
        };
    }
    if keeps_tsc {
        return Choice::Tsc(None);
    }
    if let Some(why) = refused_setup(&setup, &cwd, root) {
        return Choice::Tsc(Some(why));
    }
    let (bun, version) = match found(root, &cwd) {
        Ok(found) => found,
        Err(why) => {
            return Choice::Tsc(Some(format!(
                "{why}; install Bun 1.5 or later to check with bun check"
            )));
        }
    };
    let pinned = pin(&cwd, root);
    if let Some((pin, file)) = &pinned
        && *pin != version
    {
        let file = file.strip_prefix(root).unwrap_or(file).display();
        return Choice::Tsc(Some(format!(
            "{file} pins Bun {pin}, and the Bun found is {version}"
        )));
    }
    if triple(&version).is_none_or(|found| found < FIRST) {
        return Choice::Tsc(Some(format!(
            "Bun {version} has no bun check with kept state; install Bun 1.5 or later"
        )));
    }
    let mut notes = Vec::new();
    if let (Some(project), Some(bun)) =
        (installed_typescript(&cwd, root), bun_typescript(root, &bun))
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
    let from = match &pinned {
        Some((_, file)) => format!(
            "pinned in {}",
            file.strip_prefix(root).unwrap_or(file).display()
        ),
        None => "PATH, as the project pins no Bun".to_owned(),
    };
    checked.version = version;
    Choice::Bun {
        unit: Box::new(checked),
        notes,
        from,
    }
}

/// The checker a unit runs as its target configures it: the tool, the version and the program a
/// launch finds for it. Nothing ran that program here, so the text says "as configured".
pub fn configured(unit: &Unit, root: &Path) -> String {
    let what = match unit.version.is_empty() {
        true => unit.tool.name().to_owned(),
        false => format!("{} {}", unit.tool.name(), unit.version),
    };
    match crate::run::launch::resolved(unit, root) {
        Ok((launcher, tool)) => {
            // A program in the project shows from its root, with no `./` left in.
            let shown = |path: PathBuf| {
                let path: PathBuf = path.components().collect();
                path.strip_prefix(root)
                    .map_or(path.clone(), Path::to_path_buf)
                    .display()
                    .to_string()
            };
            // The launcher shows as the target writes it, as its path differs from host to host.
            let launcher = launcher.map(|_| format!("{} ", unit.launcher.join(" ")));
            let program = format!("{}{}", launcher.unwrap_or_default(), shown(tool));
            format!("{what} ({program}, as configured)")
        }
        Err(why) => format!("{what} (as configured; its program was not found: {why})"),
    }
}

/// Why a `bun-check` unit cannot be checked, if it cannot: a transform plugin, whose errors only
/// a patched TypeScript reports.
pub fn refused(unit: &Unit, root: &Path) -> Option<String> {
    let setup = setup(unit, &unit.cwd(root)).ok()?;
    setup.transform.then(|| {
        "a transform plugin in tsconfig needs a patched TypeScript, and bun check runs none".into()
    })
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
    // Bun reads it at the root; a copy under `compilerOptions` counts too.
    setup.mappers |= doc.get("contentMappers").is_some();
    let Some(options) = doc.get_object("compilerOptions") else {
        return Ok(());
    };
    if let Some(JsonValue::Array(plugins)) = options.get("plugins") {
        let transform = |plugin: &JsonValue<'_>| matches!(plugin, JsonValue::Object(plugin) if plugin.get("transform").is_some());
        setup.transform |= plugins.iter().any(transform);
    }
    setup.mappers |= options.get("contentMappers").is_some();
    let nearest = |held: &mut Option<bool>, key| match options.get(key) {
        Some(JsonValue::Boolean(on)) if held.is_none() => *held = Some(*on),
        _ => {}
    };
    nearest(&mut setup.strict, "strict");
    nearest(&mut setup.composite, "composite");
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

/// Whether the tsc this unit runs carries ts-patch: the program its launch runs, followed to the
/// package it belongs to. That is `ts-patch` itself, as `tspc`, or a `typescript` whose
/// `lib/tsc.js` was patched. A launcher may run any tsc, so it proves nothing.
fn patched(unit: &Unit, root: &Path) -> bool {
    if !unit.launcher.is_empty() {
        return false;
    }
    let Ok((_, program)) = crate::run::launch::resolved(unit, root) else {
        return false;
    };
    let Ok(real) = std::fs::canonicalize(program) else {
        return false;
    };
    let package = |dir: &Path| {
        let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
        let manifest: serde_json::Value = serde_json::from_str(&text).ok()?;
        manifest["name"].as_str().map(str::to_owned)
    };
    let Some((dir, name)) = real
        .ancestors()
        .skip(1)
        .find_map(|dir| Some((dir, package(dir)?)))
    else {
        return false;
    };
    match name.as_str() {
        "ts-patch" => true,
        "typescript" => std::fs::read(dir.join("lib/tsc.js"))
            .is_ok_and(|bytes| bytes.windows(8).any(|w| w == b"ts-patch")),
        _ => false,
    }
}

/// The Bun version the project pins, and the file that pins it, from the nearest place that names
/// one.
pub(crate) fn pin(cwd: &Path, root: &Path) -> Option<(String, PathBuf)> {
    for dir in upward(cwd, root) {
        let named = |version: String, name: &str| Some((version, dir.join(name)));
        if let Ok(text) = std::fs::read_to_string(dir.join(".bun-version")) {
            return named(
                text.trim().trim_start_matches('v').to_owned(),
                ".bun-version",
            );
        }
        if let Ok(text) = std::fs::read_to_string(dir.join(".tool-versions")) {
            let line = text.lines().find_map(|line| {
                let mut words = line.split_whitespace();
                (words.next() == Some("bun"))
                    .then(|| words.next())
                    .flatten()
            });
            if let Some(version) = line {
                return named(version.to_owned(), ".tool-versions");
            }
        }
        for name in ["mise.toml", ".mise.toml"] {
            let Ok(text) = std::fs::read_to_string(dir.join(name)) else {
                continue;
            };
            if let Some(version) = mise_pin(&text) {
                return named(version, name);
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("package.json"))
            && let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(version) = manifest["packageManager"]
                .as_str()
                .and_then(|named| named.strip_prefix("bun@"))
        {
            let version = version.split('+').next().unwrap_or(version).to_owned();
            return named(version, "package.json");
        }
    }
    None
}

/// The Bun version `[tools]` names in a mise file: `bun = "1.5.0"`, a list whose first entry
/// wins, or a table with `version`, in any TOML spelling.
fn mise_pin(text: &str) -> Option<String> {
    let doc: toml::Table = text.parse().ok()?;
    let value = doc.get("tools")?.get("bun")?;
    let first = match value {
        toml::Value::Array(list) => list.first()?,
        other => other,
    };
    match first {
        toml::Value::String(version) => Some(version.clone()),
        toml::Value::Table(table) => table.get("version")?.as_str().map(str::to_owned),
        _ => None,
    }
}

/// What each Bun answered in this process, by the question, the program and the folder: a run
/// asks each once, however many units it chooses for.
static ANSWERS: Mutex<BTreeMap<Question, Result<String, String>>> = Mutex::new(BTreeMap::new());

/// A question to Bun: its first word, the program and the folder it runs in.
type Question = (&'static str, PathBuf, PathBuf);

/// What `bun` prints for `words` in `dir`, trimmed, once per run, with the search path that the
/// tools of the project at `root` get. With no `dir`, it runs in a
/// private empty folder, so no project file or config is read. A Bun that does not answer within
/// [`PATIENCE`] is stopped.
fn ask(
    (root, bun): (&Path, &Path),
    dir: Option<&Path>,
    words: &'static [&'static str],
) -> Result<String, String> {
    let key = (
        words[0],
        bun.to_path_buf(),
        dir.map(Path::to_path_buf).unwrap_or_default(),
    );
    if let Some(answer) = ANSWERS.lock().ok().and_then(|map| map.get(&key).cloned()) {
        return answer;
    }
    let answer = match dir {
        Some(dir) => asked((root, bun), dir, words),
        None => super::bun_state::Throwaway::new()
            .map_err(|why| format!("could not make an empty folder: {why}"))
            .and_then(|empty| asked((root, bun), empty.path(), words)),
    };
    if let Ok(mut map) = ANSWERS.lock() {
        map.insert(key, answer.clone());
    }
    answer
}

fn asked((root, bun): (&Path, &Path), dir: &Path, words: &[&str]) -> Result<String, String> {
    use fastgate_exec::process::capture::Failed;
    let bun = bun.to_str().ok_or("Bun's path is not UTF-8")?;
    let argv: Vec<String> = std::iter::once(bun)
        .chain(words.iter().copied())
        .map(str::to_owned)
        .collect();
    let search = fastgate_base::search_path::own(root).map_err(str::to_owned)?;
    let command = crate::process::command(&argv, (search.as_deref(), dir), |_| {})
        .map_err(|_| "Bun did not start".to_owned())?;
    let out = crate::process::run(&command, PATIENCE, crate::run::Control::default()).map_err(
        |failed| match failed {
            Failed::Timeout(_) => format!(
                "Bun printed no version within {} seconds",
                PATIENCE.as_secs()
            ),
            Failed::Incomplete(_) => "Bun kept its output open after it exited".to_owned(),
            _ => "Bun did not start".to_owned(),
        },
    )?;
    let version = out.stdout.trim().to_owned();
    if out.code != Some(0) || triple(&version).is_none() {
        return Err("Bun printed no version".into());
    }
    Ok(version)
}

/// The `bun` on `PATH` and the version it prints, asked in the unit's folder so that a shim follows
/// the project's pin.
fn found(root: &Path, cwd: &Path) -> Result<(PathBuf, String), String> {
    let bun = program((root, cwd), "bun", true).map_err(|why| told(&why, "no Bun on PATH"))?;
    let version = ask((root, &bun), Some(cwd), &["--version"])?;
    Ok((bun, version))
}

/// The TypeScript version Bun follows, asked in an empty folder, so no project file is read.
fn bun_typescript(root: &Path, bun: &Path) -> Option<String> {
    ask((root, bun), None, &["-p", "process.versions.typescript"]).ok()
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
        assert!(
            said(&[r#"{ "contentMappers": [] }"#]).mappers,
            "Bun reads it at the root"
        );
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
        assert_eq!(
            pin(&web, root).map(|(version, _)| version).as_deref(),
            Some("1.5.0")
        );
        std::fs::write(root.join(".tool-versions"), "nodejs 24\nbun 1.5.1\n").expect("asdf");
        assert_eq!(
            pin(&web, root).map(|(version, _)| version).as_deref(),
            Some("1.5.1")
        );
        std::fs::write(web.join("mise.toml"), "[tools]\nbun = \"1.5.2\"\n").expect("mise");
        assert_eq!(
            pin(&web, root).map(|(version, _)| version).as_deref(),
            Some("1.5.2")
        );
        std::fs::write(web.join(".bun-version"), "1.5.3\n").expect("a pin");
        assert_eq!(
            pin(&web, root).map(|(version, _)| version).as_deref(),
            Some("1.5.3")
        );
    }

    #[test]
    fn every_way_asdf_and_mise_write_a_pin_is_read() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        std::fs::write(root.join(".tool-versions"), "nodejs\t24\nbun\t1.5.4\n").expect("asdf");
        assert_eq!(
            pin(root, root).map(|(version, _)| version).as_deref(),
            Some("1.5.4"),
            "a tab"
        );
        std::fs::remove_file(root.join(".tool-versions")).expect("gone");
        for (text, version) in [
            ("[tools]\nbun = { version = \"1.5.5\" }\n", "1.5.5"),
            ("[tools]\nbun = [\"1.5.6\", \"1.4.0\"]\n", "1.5.6"),
            ("tools.bun = \"1.5.7\"\n", "1.5.7"),
            ("[tools]\n\"bun\" = \"1.5.8\"\n", "1.5.8"),
        ] {
            std::fs::write(root.join("mise.toml"), text).expect("mise");
            assert_eq!(
                pin(root, root).map(|(version, _)| version).as_deref(),
                Some(version),
                "{text}"
            );
        }
        std::fs::write(root.join("mise.toml"), "[env]\nbun = \"x\"\n").expect("mise");
        assert_eq!(pin(root, root), None, "only [tools] pins");
    }

    #[cfg(unix)]
    fn tsc_unit(executable: Option<&str>, launcher: &[&str]) -> Unit {
        Unit {
            name: "types".into(),
            tool: Tool::Tsc,
            root: "web".into(),
            paths: vec![],
            launcher: launcher.iter().map(|word| (*word).to_owned()).collect(),
            executable: executable.map(str::to_owned),
            version: "5.9.3".into(),
            project_file: None,
            args: vec![],
            clippy: Default::default(),
            incremental: false,
        }
    }

    #[cfg(unix)]
    /// A `typescript` package at `dir`, its `tsc.js` patched or not, with `bin/tsc` beside it.
    fn typescript(dir: &Path, patched: bool) {
        std::fs::create_dir_all(dir.join("lib")).expect("lib");
        std::fs::create_dir_all(dir.join("bin")).expect("bin");
        std::fs::write(dir.join("package.json"), r#"{"name":"typescript"}"#).expect("manifest");
        let text = if patched {
            "/* ts-patch */"
        } else {
            "/* tsc */"
        };
        std::fs::write(dir.join("lib/tsc.js"), text).expect("tsc.js");
        std::fs::write(dir.join("bin/tsc"), "#!/usr/bin/env node\n").expect("bin");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(dir.join("bin/tsc"), mode).expect("it runs");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_tsc_the_unit_runs_counts_as_patched() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        typescript(&root.join("node_modules/typescript"), true);
        typescript(&root.join("web/node_modules/typescript"), false);
        std::fs::create_dir_all(root.join("web/node_modules/.bin")).expect(".bin");
        let bin = root.join("web/node_modules/.bin/tsc");
        std::os::unix::fs::symlink("../typescript/bin/tsc", &bin).expect("the link");
        let own = tsc_unit(Some("node_modules/.bin/tsc"), &[]);
        assert!(
            !patched(&own, root),
            "a patched tsc above is not the one it runs"
        );
        typescript(&root.join("web/node_modules/typescript"), true);
        assert!(patched(&own, root));
        let launched = tsc_unit(Some("node_modules/.bin/tsc"), &["npx"]);
        assert!(!patched(&launched, root), "a launcher may run another tsc");
        let missing = tsc_unit(Some("node_modules/.bin/none"), &[]);
        assert!(!patched(&missing, root));
    }

    #[test]
    fn yarn_plug_n_play_is_found_up_to_the_root() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        let web = root.join("web");
        std::fs::create_dir(&web).expect("web");
        assert!(!pnp(&web, root));
        std::fs::write(root.join(".pnp.cjs"), "").expect("pnp");
        assert!(pnp(&web, root));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(triple("1.4.5") < Some(FIRST));
        assert!(triple("1.5.0") >= Some(FIRST));
        assert!(triple("1.10.0-canary.1") > Some(FIRST));
        assert_eq!(triple("one"), None);
        assert_ne!(minor("7.0.2"), minor("7.1.0"));
    }

    /// None of these is an answer, so tsc checks, and the note says why.
    #[cfg(unix)]
    #[test]
    fn a_bun_that_prints_no_version_is_stopped_and_says_what_it_did() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path();
        let rows = [
            ("exec sleep 60", "Bun printed no version within 5 seconds"),
            (
                "sleep 60 & echo 1.5.0",
                "Bun kept its output open after it exited",
            ),
            ("echo one", "Bun printed no version"),
            ("echo 1.5.0; exit 1", "Bun printed no version"),
        ];
        let buns = [0, 1, 2, 3].map(|at| root.join(format!("bun{at}")));
        for (bun, (does, _)) in buns.iter().zip(rows) {
            std::fs::write(bun, format!("#!/bin/sh\n{does}\n")).expect("written");
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(bun, mode).expect("it runs");
        }
        // Side by side, because the first one takes all of its time.
        std::thread::scope(|scope| {
            for (bun, (does, said)) in buns.iter().zip(rows) {
                scope.spawn(move || {
                    let answer = asked((root, bun), root, &["--version"]);
                    assert_eq!(answer, Err(said.to_owned()), "{does}");
                });
            }
        });
    }
}
