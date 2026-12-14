//! What a target tests: one solution or one project, and the test platform that runs it.

use jsonc_parser::JsonValue;
use std::path::{Path, PathBuf};

const SOLUTIONS: [&str; 2] = ["slnx", "sln"];
const PROJECTS: [&str; 3] = ["csproj", "fsproj", "vbproj"];

/// The solution or project of one target.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Project {
    pub file: PathBuf,
    pub solution: bool,
}

impl Project {
    /// The file the target names, else the one in the folder it runs in.
    pub(crate) fn find(cwd: &Path, named: Option<&str>) -> Result<Self, String> {
        let file = named.map_or_else(|| cwd.to_owned(), |named| cwd.join(named));
        if file.is_dir() {
            return Self::only_one(&file);
        }
        if !file.is_file() {
            return Err(format!("its `project-file` {} is no file", file.display()));
        }
        let solution = is(&file, &SOLUTIONS) || is(&file, &["slnf"]);
        if !solution && !is(&file, &PROJECTS) {
            return Err(format!(
                "its `project-file` {} is no solution and no project",
                file.display()
            ));
        }
        Ok(Self { file, solution })
    }

    fn only_one(folder: &Path) -> Result<Self, String> {
        let unread = |e: std::io::Error| format!("{}: {e}", folder.display());
        let mut files = Vec::new();
        for entry in std::fs::read_dir(folder).map_err(unread)? {
            files.push(entry.map_err(unread)?.path());
        }
        files.sort();
        for (kinds, solution) in [(&SOLUTIONS[..], true), (&PROJECTS[..], false)] {
            let mut found: Vec<&PathBuf> = files.iter().filter(|file| is(file, kinds)).collect();
            // A project that moves to the new format keeps the old file beside the new one.
            let new = |old: &Path| files.contains(&old.with_extension("slnx"));
            found.retain(|file| !is(file, &["sln"]) || !new(file));
            match found[..] {
                [] => {}
                [file] => {
                    let file = file.clone();
                    return Ok(Self { file, solution });
                }
                _ => {
                    let names = found.iter().filter_map(|file| file.file_name());
                    let names: Vec<_> = names.map(|name| name.to_string_lossy()).collect();
                    return Err(format!(
                        "{} holds {}: name one with `project-file`",
                        folder.display(),
                        names.join(" and ")
                    ));
                }
            }
        }
        Err(format!(
            "{} holds no solution and no project: name one with `project-file`",
            folder.display()
        ))
    }
}

pub(crate) fn is(file: &Path, kinds: &[&str]) -> bool {
    let kind = file.extension().and_then(|kind| kind.to_str());
    kind.is_some_and(|kind| kinds.iter().any(|one| kind.eq_ignore_ascii_case(one)))
}

pub(crate) fn is_project(file: &Path) -> bool {
    is(file, &PROJECTS)
}

/// The oldest SDK whose `dotnet test` can start the modules of Microsoft.Testing.Platform itself.
const OLDEST_PLATFORM_SDK: u32 = 10;

/// Whether `dotnet test` starts the modules itself, by the SDK's own rule: the nearest
/// `global.json` names Microsoft.Testing.Platform. An older SDK does not read that name.
pub(crate) fn starts_modules(cwd: &Path, version: &str) -> Result<bool, String> {
    let major = version.split('.').next().and_then(|part| part.parse().ok());
    if major.is_none_or(|major: u32| major < OLDEST_PLATFORM_SDK) {
        return Ok(false);
    }
    let mut files = cwd.ancestors().map(|folder| folder.join("global.json"));
    let Some(file) = files.find(|file| file.is_file()) else {
        return Ok(false);
    };
    let wrong = |why: String| format!("{}: {why}", file.display());
    let text = std::fs::read_to_string(&file).map_err(|e| wrong(e.to_string()))?;
    let json = jsonc_parser::parse_to_value(&text, &Default::default())
        .map_err(|e| wrong(e.to_string()))?;
    let runner = match &json {
        Some(JsonValue::Object(all)) => all.get_object("test").and_then(|t| t.get_string("runner")),
        _ => None,
    };
    Ok(runner.is_some_and(|name| name.eq_ignore_ascii_case("Microsoft.Testing.Platform")))
}

#[cfg(test)]
mod tests;
