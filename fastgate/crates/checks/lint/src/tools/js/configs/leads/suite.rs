//! Where the settings of a test tool lead: Vitest, Jest and Bun. Many of their keys name a file, such
//! as a set-up file or a preload, and none of the tools says before a run which ones it reads.

use super::{is_code, is_package, is_path, is_project, modules, names, texts};
use crate::tools::chains::{Chain, beside, extended, read};
use fastgate_diag::findings::finding::lexical;
use fastgate_workspace::check::Tool;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What to ask of the settings.
pub struct Asked<'a> {
    /// The folder where the tool starts, which Jest calls `<rootDir>`.
    pub top: &'a Path,
    /// Whether the paths of the tests hold a file. It counts by them, and what it imports is as
    /// much theirs to say as what a test imports.
    pub held: &'a dyn Fn(&Path) -> bool,
    /// Which files exist.
    pub there: &'a dyn Fn(&Path) -> bool,
}

/// Every file that `settings` lead to and that the tests' paths do not hold: each one that a text in
/// them names, followed to what it imports, and each config that a project of TypeScript extends.
/// The installed packages count by themselves.
pub fn files(settings: &BTreeSet<PathBuf>, asked: &Asked<'_>) -> BTreeSet<PathBuf> {
    let (projects, configs): (Vec<_>, Vec<_>) = settings.iter().partition(|file| is_project(file));
    let mut found = BTreeSet::new();
    for project in projects {
        let mut chain = Chain::default();
        // A chain that breaks off says how far it came, and the tool reads no further either.
        let _ = extended(Tool::Tsc, project, true, &mut chain);
        found.extend(chain.used.into_iter().chain(chain.missing));
    }
    found.retain(|file| !is_package(file) && !(asked.held)(file));
    let mut left: Vec<_> = configs.iter().flat_map(|file| named(file, asked)).collect();
    while let Some(file) = left.pop() {
        // Fastgate opens no file that may hold credentials.
        if !fastgate_base::forbidden(&file)
            && !is_package(&file)
            && !(asked.held)(&file)
            && found.insert(file.clone())
            && is_code(&file)
        {
            left.extend(names(&file, asked.there));
        }
    }
    found
}

/// The files that a text of the settings `file` names, from its own folder or from the tool's. A
/// manifest holds settings under `jest` alone.
fn named(file: &Path, asked: &Asked<'_>) -> Vec<PathBuf> {
    let mut text = read(file).ok().flatten().unwrap_or_default();
    if file.ends_with("package.json") {
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        text = doc["jest"].to_string();
    }
    let from = |name: &str| -> Vec<PathBuf> {
        if let Some(below) = name.strip_prefix("<rootDir>/") {
            return vec![asked.top.join(below)];
        }
        if is_path(name) {
            return vec![beside(file, name)];
        }
        let plain = |c: char| c.is_alphanumeric() || "/._-@+".contains(c);
        match name.contains(['/', '.']) && name.chars().all(plain) {
            true => vec![file.with_file_name(name), asked.top.join(name)],
            false => Vec::new(),
        }
    };
    let places = texts(&text).flat_map(from);
    let places: BTreeSet<_> = places.map(|place| lexical(&place)).collect();
    let files = places.iter().flat_map(|place| modules(place, asked.there));
    files.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each kind of settings with the files that it leads to.
    const LEADS: [(&str, &str, &[&str]); 7] = [
        (
            "vitest.config.ts",
            "import { env } from './shared'\n// it's here: 'more'\n\
             export default { test: { env, setupFiles: ['test/set-up.tsx', './web/held.ts'], \
             environment: 'node', include: ['web/**'] } }\n",
            &["more.mjs", "shared.ts", "test/set-up.tsx"],
        ),
        (
            "jest.config.js",
            "module.exports = { setupFiles: ['<rootDir>/test/set-up'] }\n",
            &["test/set-up.tsx"],
        ),
        (
            "package.json",
            r#"{"main": "./shared.ts", "jest": {"globalSetup": "./more.mjs"}}"#,
            &["more.mjs"],
        ),
        (
            "bunfig.toml",
            "[test]\npreload = [\"./more.mjs\"]\n",
            &["more.mjs"],
        ),
        (
            "tsconfig.json",
            r#"{"extends": "./base.json", "include": ["shared.ts"]}"#,
            &["base.json", "test/tsconfig.json"],
        ),
        ("vite.config.ts", "import x from 'vitest/config'\n", &[]),
        ("vite.config.js", "import './.env.mjs'\n", &[]),
    ];

    #[test]
    fn a_setting_leads_to_each_file_that_it_names() {
        let dir = tempfile::tempdir().expect("a folder");
        let write = |file: &str, text: &str| {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("a folder");
            std::fs::write(file, text).expect("a file");
        };
        for (file, text) in [
            ("shared.ts", "export * from './more.mjs'\n"),
            ("more.mjs", "import '../outside'\n"),
            (".env.mjs", "import './more.mjs'\n"),
            ("test/set-up.tsx", ""),
            ("test/tsconfig.json", "{}"),
            ("base.json", r#"{"extends": "./test/tsconfig.json"}"#),
            ("web/held.ts", "import '../test/set-up'\n"),
            ("node_modules/vitest/config.js", ""),
        ] {
            write(file, text);
        }
        let asked = Asked {
            top: dir.path(),
            held: &|file| file.starts_with(dir.path().join("web")),
            there: &Path::is_file,
        };
        for (file, text, leads) in LEADS {
            write(file, text);
            let settings = [dir.path().join(file)].into();
            let expected: BTreeSet<_> = leads.iter().map(|to| dir.path().join(to)).collect();
            assert_eq!(files(&settings, &asked), expected, "{file}");
        }
    }
}
