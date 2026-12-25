//! Where the configs of oxlint and oxfmt lead. One in TypeScript is a program that imports others, one
//! in JSON names plugins, and a project of TypeScript extends another and names folders. Neither
//! tool says what it read of these.

use super::{beside, is_json, named_places, shown};
use crate::tools::chains::{Chain, extended, read};
use disk::Disk;
use fastgate_workspace::check::Tool;
use jsonc_parser::JsonValue;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

mod disk;
pub mod suite;

/// The endings of a module that a config can be or import.
const CODE: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

/// Whether `config` is a project of TypeScript.
pub(super) fn is_project(config: &Path) -> bool {
    let name = config.file_name().and_then(|name| name.to_str());
    is_json(config) && name.is_some_and(|name| name.starts_with("tsconfig"))
}

/// Every module, plugin and place that `configs` lead to, each module followed to what it imports.
/// A package of the checkout is left out, because the installed packages count by themselves.
pub(crate) fn places(root: &Path, configs: &BTreeSet<String>) -> Vec<String> {
    let files = configs.iter().map(|config| root.join(config));
    let (projects, mut left): (Vec<_>, Vec<_>) = files.partition(|file| is_project(file));
    let mut places = projects_lead_to(root, &projects);
    let mut seen: BTreeSet<PathBuf> = left.iter().cloned().collect();
    let disk = Disk::default();
    while let Some(config) = left.pop() {
        for place in names(&config, &disk) {
            let inside = place.strip_prefix(root).unwrap_or(Path::new(""));
            if !is_package(inside) && seen.insert(place.clone()) {
                places.push(place.display().to_string());
                left.push(place);
            }
        }
    }
    places
}

/// The configs that `projects` extend, and the places that all of them name.
fn projects_lead_to(root: &Path, projects: &[PathBuf]) -> Vec<String> {
    let mut configs = BTreeSet::new();
    for project in projects.iter().filter(|project| project.is_file()) {
        let mut chain = Chain::default();
        // One that cannot be followed is a fault of the type checker's unit, not of this one.
        let _ = extended(Tool::Tsc, project, true, &mut chain);
        configs.insert(shown(root, project));
        configs.extend(chain.used.iter().map(|config| shown(root, config)));
    }
    named_places(root, &configs)
}

/// Whether the file belongs to an installed package.
fn is_package(path: &Path) -> bool {
    let mut parts = path.components();
    parts.any(|part| part.as_os_str() == "node_modules")
}

fn is_code(path: &Path) -> bool {
    let ending = path.extension().and_then(|ending| ending.to_str());
    ending.is_some_and(|ending| CODE.contains(&ending))
}

/// The files that `config` imports, or its plugins when it is JSON.
fn names(config: &Path, disk: &Disk<'_>) -> Vec<PathBuf> {
    let code = is_code(config);
    if !code && !is_json(config) {
        return Vec::new();
    }
    let text = read(config).ok().flatten().unwrap_or_default();
    if code {
        // A name of no file is another string, such as the pattern of a rule.
        let names = quoted(&text).map(|name| beside(config, name));
        return names.flat_map(|name| modules(&name, disk)).collect();
    }
    let mut plugins = Vec::new();
    if let Ok(Some(JsonValue::Object(doc))) =
        jsonc_parser::parse_to_value(&text, &Default::default())
    {
        for plugin in doc
            .get_array("jsPlugins")
            .into_iter()
            .flat_map(|list| list.iter())
        {
            match plugin {
                JsonValue::String(name) => plugins.push(name.to_string()),
                JsonValue::Object(plugin) => {
                    plugins.extend(plugin.get_string("specifier").map(|name| name.to_string()));
                }
                _ => {}
            }
        }
    }
    let paths = plugins.iter().filter(|name| is_path(name));
    let paths = paths.map(|name| beside(config, name));
    let found = paths.flat_map(|name| match modules(&name, disk) {
        none if none.is_empty() => vec![name],
        found => found,
    });
    found.collect()
}

/// The files that `name` can mean as a module: itself, itself with an ending, the TypeScript file
/// behind a `.js` name, and what a folder says it holds. Which one wins depends on the loader, so
/// each that is there counts.
fn modules(path: &Path, disk: &Disk<'_>) -> Vec<PathBuf> {
    let Some((folder, name)) = path.parent().zip(path.file_name()) else {
        return Vec::new();
    };
    let name = name.to_string_lossy();
    let typed = path.extension().and(name.strip_suffix("js"));
    // Most texts name no file at all.
    if !disk.may_hold(folder, typed.unwrap_or(&name), true) {
        return Vec::new();
    }
    let ending = |name: &str| {
        let endings = CODE.iter().chain(&["json"]);
        let names = endings.map(|ending| format!("{name}.{ending}"));
        names.collect::<Vec<_>>()
    };
    let typed = typed.map(|kind| format!("{kind}ts"));
    let names = ending(&name).into_iter().chain(typed);
    let names = names.chain([name.to_string()]);
    let mut files: Vec<_> = disk.files(folder, names).collect();
    if disk.may_hold(folder, &name, false) {
        let names = ending("index").into_iter();
        files.extend(disk.files(path, names.chain(["package.json".to_owned()])));
    }
    files
}

fn is_path(name: &str) -> bool {
    name.starts_with('.') || Path::new(name).is_absolute()
}

/// Every text between quotes that reads as a path.
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    texts(text).filter(|name| is_path(name))
}

/// Every text between two equal quotes of one line. An apostrophe in a comment pairs up with the
/// next quote, so each quote is taken as an opening one.
fn texts(text: &str) -> impl Iterator<Item = &str> {
    let quotes = |c: char| matches!(c, '\'' | '"' | '`');
    text.match_indices(quotes).filter_map(|(at, quote)| {
        let rest = &text[at + quote.len()..];
        let name = &rest[..rest.find(quote)?];
        (!name.contains('\n')).then_some(name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::check::Unit;

    /// Configs that stay in the checkout. What the first imports and what the second loads counts
    /// too.
    const IMPORTS: &str = "import rules from './rules.js'\n// it's fine: ['../*', '../../**']\nimport more from './more'\n";
    const LOADS: &str = r#"{"$schema":"../node_modules/oxlint/schema.json","jsPlugins":["./own"],"rules":{"no-restricted-imports":["error","../*"]}}"#;

    fn write(folder: &Path, file: &str, text: &str) {
        let file = folder.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn oxlint_in_web() -> Unit {
        Unit {
            name: "u".into(),
            tool: Tool::Oxlint,
            root: "web".into(),
            paths: vec!["src".into()],
            launcher: vec![],
            executable: None,
            version: "1".into(),
            project_file: None,
            args: vec![],
            clippy: Default::default(),
            incremental: false,
        }
    }

    /// Each file with a text that leads out of the checkout, and the file it leads to there.
    const OUT: [(&str, &str, &str); 7] = [
        (
            "web/tsconfig.json",
            r#"{"extends":"{out}/base.json"}"#,
            "base.json",
        ),
        (
            "web/more/index.ts",
            "export * from '{out}/shared'\n",
            "shared.ts",
        ),
        (
            "web/more/index.ts",
            "export * from '{out}/folder'\n",
            "folder/index.js",
        ),
        (
            "web/more/index.ts",
            "export * from '{out}/shared.js'\n",
            "shared.ts",
        ),
        (
            "web/rules.ts",
            "export * from '{out}/plugin.js'\n",
            "plugin.js",
        ),
        (
            "web/.oxlintrc.json",
            r#"{"jsPlugins":["./own",{"name":"it","specifier":"{out}/plugin.js"}]}"#,
            "plugin.js",
        ),
        (
            "web/own.js",
            "module.exports = require('{out}/shared')\n",
            "shared.ts",
        ),
    ];

    /// A checkout whose configs stay in it, and a folder outside.
    fn checkout_and_outside() -> [tempfile::TempDir; 2] {
        let [dir, outside] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        for (file, text) in [
            ("web/src/a.ts", "export {}\n"),
            ("web/oxlint.config.ts", IMPORTS),
            ("web/.oxlintrc.json", LOADS),
            ("web/tsconfig.json", r#"{"include":["src"]}"#),
            ("web/rules.ts", "export default {}\n"),
            ("web/more/index.ts", "export default {}\n"),
            ("web/own.js", "module.exports = {}\n"),
        ] {
            write(dir.path(), file, text);
        }
        for (file, text) in [
            ("plugin.js", ""),
            ("base.json", "{}"),
            ("shared.ts", ""),
            ("folder/index.js", ""),
        ] {
            write(outside.path(), file, text);
        }
        [dir, outside]
    }

    #[test]
    fn a_place_outside_the_checkout_is_told_however_a_config_leads_to_it() {
        let [dir, outside] = checkout_and_outside();
        let root = dir.path();
        let leads_out = || {
            let files = ["web/src/a.ts".to_owned()];
            let configs = crate::inputs::configs::resolve(&oxlint_in_web(), root, &files).unwrap();
            let places = places(root, &configs);
            for inside in ["web/rules.ts", "web/more/index.ts", "web/own.js"] {
                let inside = root.join(inside);
                let told = places.iter().any(|place| Path::new(place) == inside);
                assert!(told, "{inside:?} in {places:?}");
            }
            let out = |place: &&String| !Path::new(place).starts_with(root);
            places.iter().find(out).cloned()
        };
        assert_eq!(leads_out(), None);
        for (file, text, to) in OUT {
            let inside = std::fs::read_to_string(root.join(file)).unwrap();
            let out = outside.path().display().to_string();
            write(root, file, &text.replace("{out}", &out));
            let expected = outside.path().join(to).display().to_string();
            assert_eq!(leads_out(), Some(expected), "{file}: {text}");
            write(root, file, &inside);
        }
        assert_eq!(leads_out(), None);
    }
}
