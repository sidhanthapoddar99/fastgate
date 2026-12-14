//! What a pass of a CMake target depends on. All of it can be asked before any build folder is
//! made, so a new worktree can ask too.

use crate::project::{COMPILERS, Project, compiler, read_env};
use crate::sharing;
use fastgate_run::language::{Ask, PassInputs, ToolQuery};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The whole checkout is an input, its ignored files too, because a test can read any file and
/// CMake names none of them.
pub(crate) fn of(
    project: &Project<'_>,
    root: &Path,
    env: &BTreeMap<String, String>,
    ask: &Ask<'_>,
) -> Result<PassInputs, String> {
    let get = |name: &str| env.get(name).cloned();
    let mut files = project.settings_files(root, &get)?;
    for file in &files {
        hides_a_compiler(file)?;
    }
    let mut facts = vec![
        fact("configure", project.words.join("\0")),
        fact("preset", project.preset.unwrap_or_default()),
        fact("build type", project.build_type.unwrap_or_default()),
    ];
    let version = |program: &Path| {
        ask(&ToolQuery {
            program: program.display().to_string(),
            args: vec!["--version".into()],
            cwd: root.to_owned(),
        })
    };
    facts.push(fact("cmake", version(Path::new("cmake"))?));
    facts.push(generator(project, &get, &version)?);
    let compilers = COMPILERS.map(|row| (row.0, compiler(project, row, &get)));
    if compilers.iter().all(|(_, program)| program.is_none()) {
        return Err("no C or C++ compiler was found, so its version is not known".into());
    }
    for (language, program) in compilers {
        let said = match &program {
            Some(program) => {
                // Another compiler can report the same version.
                files.push(real(program)?);
                format!("{}\n{}", program.display(), version(program)?)
            }
            None => "none".into(),
        };
        facts.push(fact(&format!("{language} compiler"), said));
    }
    // A run without ccache, as after a fetch that failed, is the compiler's own work, so it may
    // answer for one with it.
    if sharing::wanted(project, root, &get) {
        facts.push(fact("shared compiles", sharing::identity()));
    }
    let read = read_env(env.clone().into_iter());
    facts.extend(read.map(|(name, value)| fact(&format!("env {name}"), value)));
    Ok(PassInputs {
        folders: vec![root.to_owned()],
        files,
        facts,
        ..PassInputs::default()
    })
}

fn real(program: &Path) -> Result<PathBuf, String> {
    let unread = |why| format!("{}: {why}", program.display());
    fastgate_base::path::canonical(program).map_err(unread)
}

fn fact(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

/// The generator and the version of its build tool. Without a name CMake takes its own default,
/// which its version settles.
fn generator(
    project: &Project<'_>,
    env: &dyn Fn(&str) -> Option<String>,
    version: &dyn Fn(&Path) -> Result<String, String>,
) -> Result<(String, String), String> {
    let name = project.generator(env);
    let tool = match name {
        Some(_) => version(Path::new("ninja"))?,
        None => String::new(),
    };
    Ok(fact(
        "generator",
        format!("{}\n{tool}", name.unwrap_or_default()),
    ))
}

/// A settings file that names a compiler itself leaves its version unknown, until a configure call
/// has read it.
fn hides_a_compiler(file: &PathBuf) -> Result<(), String> {
    let text = std::fs::read(file).map_err(|why| format!("{}: {why}", file.display()))?;
    let text = String::from_utf8_lossy(&text);
    let names = ["_COMPILER", "toolchainFile", "include("];
    if let Some(named) = names.iter().find(|name| text.contains(**name)) {
        return Err(format!(
            "{} holds `{named}`, so the compiler it picks is not known before a configure",
            file.display()
        ));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
