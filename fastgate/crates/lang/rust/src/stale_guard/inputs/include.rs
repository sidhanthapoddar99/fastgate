//! The `include` patterns of a package's manifest. With them Cargo lists the package from the disk,
//! so a file that Git ignores can be one of its files.

use std::path::Path;
use toml::Value;

/// The patterns of `package`, its own or the ones it inherits from its workspace, or none. A
/// pattern that names every file stands for a list that cannot be found.
pub(super) fn patterns(package: &Path) -> Vec<String> {
    let read = |folder: &Path| crate::inputs::document(&folder.join("Cargo.toml")).ok()?;
    let Some(own) = read(package).and_then(|doc| doc.get("package").cloned()) else {
        return Vec::new();
    };
    let include = match own.get("include") {
        Some(Value::Table(_)) => {
            let workspace = match own.get("workspace").and_then(Value::as_str) {
                Some(folder) => read(&package.join(folder)),
                None => package
                    .ancestors()
                    .filter_map(read)
                    .find(|doc| doc.get("workspace").is_some()),
            };
            let shared = |doc: Value| {
                doc.get("workspace")?
                    .get("package")?
                    .get("include")
                    .cloned()
            };
            let Some(list) = workspace.and_then(shared) else {
                return vec!["*".to_owned()];
            };
            Some(list)
        }
        own => own.cloned(),
    };
    let patterns = include.as_ref().and_then(Value::as_array);
    patterns
        .into_iter()
        .flatten()
        .filter_map(|pattern| pattern.as_str().map(str::to_owned))
        .collect()
}

/// Whether one of `patterns`, which have the form of `.gitignore` lines, names the file at `path`
/// or a folder above it. A pattern this cannot read names every file, and one that takes files
/// back out is left alone, because one file too many costs only a rebuild.
pub(super) fn names(patterns: &[String], path: &Path) -> bool {
    patterns
        .iter()
        .filter(|pattern| !pattern.starts_with('!'))
        .any(|pattern| {
            let name = pattern.trim_end_matches('/');
            let glob = match name.strip_prefix('/') {
                Some(anchored) => anchored.to_owned(),
                None if name.contains('/') => name.to_owned(),
                None => format!("**/{name}"),
            };
            fastgate_base::glob::path(&glob).map_or(true, |glob| {
                let glob = glob.compile_matcher();
                path.ancestors().any(|part| glob.is_match(part))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inherited_list_comes_from_the_packages_own_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let write = |folder: &str, text: &str| {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join("Cargo.toml"), text).unwrap();
        };
        let shared = |name: &str| format!("[workspace.package]\ninclude = ['{name}']\n");
        write("", &shared("outer"));
        write("ext", &shared("inner"));
        write("other", &shared("named"));
        write("bare", "[workspace]\n");
        for (folder, workspace, expected) in [
            ("member", "", "outer"),
            ("ext/member", "", "inner"),
            ("ext/pointed", "workspace = '../../other'\n", "named"),
            ("bare/member", "", "*"),
        ] {
            write(
                folder,
                &format!("[package]\n{workspace}include.workspace = true\n"),
            );
            assert_eq!(patterns(&dir.path().join(folder)), [expected], "{folder}");
        }
    }

    #[test]
    fn patterns_name_files_as_gitignore_lines_do() {
        let named = |pattern: &str, path: &str| names(&[pattern.to_owned()], Path::new(path));
        for (pattern, path) in [
            ("data", "data/a.txt"),
            ("data/", "deep/data/a.txt"),
            ("*.bin", "deep/model.bin"),
            ("/data/*.txt", "data/a.txt"),
            ("src/**/*", "src/deep/a.rs"),
            ("[", "anything"),
            ("*", "deep/a.rs"),
        ] {
            assert!(named(pattern, path), "{pattern} {path}");
        }
        for (pattern, path) in [
            ("/data", "deep/data/a.txt"),
            ("*.bin", "model.txt"),
            ("!*.txt", "a.txt"),
        ] {
            assert!(!named(pattern, path), "{pattern} {path}");
        }
    }
}
