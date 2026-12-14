//! Whether every test module of a target that runs on Microsoft.Testing.Platform can write a TRX
//! report. A module fails on a flag it does not know, so one is given only when all of them know it.
//! What each project resolved to, as its restore wrote it down, says so.

use crate::project::{Project, is_project};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Each package that writes a TRX report, with the flag that asks for one.
const WRITERS: [(&str, &str); 2] = [
    ("xunit.v3.core", "--report-xunit-trx"),
    ("microsoft.testing.extensions.trxreport", "--report-trx"),
];

/// Files beside a solution that set the packages of its projects.
const SHARED: [&str; 4] = [
    "Directory.Build.props",
    "Directory.Build.targets",
    "Directory.Packages.props",
    "global.json",
];

/// The projects of one target, with the place of what each resolved to.
pub(super) struct Modules {
    projects: Vec<(PathBuf, Option<PathBuf>)>,
    /// The folder of the solution, or of the one project.
    folder: PathBuf,
}

impl Modules {
    /// `Err` when the projects of the target are not known.
    pub(super) fn of(project: &Project) -> Result<Self, String> {
        let projects = match project.solution {
            true => listed(&project.file)?,
            false => vec![project.file.clone()],
        };
        let resolved = |file: PathBuf| {
            let assets = assets(&file);
            (file, assets)
        };
        Ok(Self {
            projects: projects.into_iter().map(resolved).collect(),
            folder: project.file.with_file_name(""),
        })
    }

    /// Whether each project was restored after its files last changed.
    pub(super) fn restored(&self) -> bool {
        let time = |file: &Path| file.metadata().and_then(|meta| meta.modified()).ok();
        let shared = SHARED.map(|name| time(&self.folder.join(name)));
        let shared: Option<SystemTime> = shared.into_iter().flatten().max();
        self.projects.iter().all(|(file, assets)| {
            let restored = assets.as_deref().and_then(time);
            restored.is_some() && restored >= time(file).max(shared)
        })
    }

    /// The flag that every test module knows, or `None` when there is no such flag.
    pub(super) fn flag(&self) -> Result<Option<&'static str>, String> {
        let mut known = WRITERS.to_vec();
        let mut modules = 0;
        for (file, assets) in &self.projects {
            let assets = assets
                .as_ref()
                .ok_or(format!("{} was not restored", file.display()))?;
            let wrong = |why: String| format!("{}: {why}", assets.display());
            let text = std::fs::read(assets).map_err(|e| wrong(e.to_string()))?;
            let json: Value = serde_json::from_slice(&text).map_err(|e| wrong(e.to_string()))?;
            let targets = json["targets"].as_object();
            for target in targets.ok_or(wrong("it names no target".into()))?.values() {
                let packages = packages(target);
                if packages
                    .iter()
                    .any(|name| name == "microsoft.testing.platform")
                {
                    modules += 1;
                    known.retain(|(package, _)| holds(&packages, package));
                }
            }
        }
        Ok(known.first().filter(|_| modules > 0).map(|(_, flag)| *flag))
    }
}

/// The packages of one target framework, in lowercase and without their versions.
fn packages(target: &Value) -> Vec<String> {
    let all = target.as_object().into_iter().flatten();
    let name = |entry: &String| entry.split('/').next().unwrap_or(entry).to_lowercase();
    all.map(|(entry, _)| name(entry)).collect()
}

/// xunit names the variant of its package for each version of the platform, as in
/// `xunit.v3.core.mtp-v2`.
fn holds(packages: &[String], package: &str) -> bool {
    let variant = |name: &String| {
        (name.strip_prefix(package)).is_some_and(|rest| rest.is_empty() || rest.starts_with(".mtp"))
    };
    packages.iter().any(variant)
}

/// The projects a solution names, in its old format or its new one: each is a path in quotes.
fn listed(solution: &Path) -> Result<Vec<PathBuf>, String> {
    let wrong = |why: &str| format!("{} {why}", solution.display());
    if crate::project::is(solution, &["slnf"]) {
        return Err(wrong("is a filter of a solution"));
    }
    let text = std::fs::read_to_string(solution).map_err(|e| wrong(&e.to_string()))?;
    let folder = solution.parent().unwrap_or(solution);
    let paths = text.split('"').map(|path| path.replace('\\', "/"));
    let files: Vec<_> = (paths.map(|path| folder.join(path)))
        .filter(|path| is_project(path))
        .collect();
    (!files.is_empty())
        .then_some(files)
        .ok_or_else(|| wrong("names no project"))
}

/// Where the restore of a project wrote what it resolved to: beside it, or in the one folder for
/// all that the build makes.
fn assets(project: &Path) -> Option<PathBuf> {
    const FILE: &str = "project.assets.json";
    let name = project.file_stem()?;
    let folder = project.parent()?;
    let shared = folder
        .ancestors()
        .map(|above| above.join("artifacts/obj").join(name).join(FILE));
    let mut places = [folder.join("obj").join(FILE)].into_iter().chain(shared);
    places.find(|file| file.is_file())
}

#[cfg(test)]
mod tests;
