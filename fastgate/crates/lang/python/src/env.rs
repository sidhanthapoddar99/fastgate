//! The Python a target's tests run with. Files alone decide it, except that poetry is asked where
//! it put its environment. Nothing here installs a package or starts `uv run`, which may.

use fastgate_base::executable::{is_executable, which};
use fastgate_run::language::ToolQuery;
use fastgate_workspace::config::{Run, Suite};
use std::path::{Path, PathBuf};

/// The lock file of each tool that makes an environment, the command that makes it and the one
/// that adds pytest to it.
const LOCKS: [(&str, &str, &str); 3] = [
    ("uv.lock", "uv sync", "uv add --dev pytest"),
    (
        "poetry.lock",
        "poetry install",
        "poetry add --group dev pytest",
    ),
    ("pdm.lock", "pdm install", "pdm add -dG test pytest"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Python {
    pub program: PathBuf,
    /// The virtual environment it belongs to, when it has one.
    pub env: Option<PathBuf>,
}

/// Where to look, and how to ask.
pub(crate) struct Search<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    /// The target's own `executable`.
    pub executable: Option<&'a Path>,
    /// A variable of the environment the tests get.
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub ask: &'a dyn Fn(&ToolQuery) -> Result<String, String>,
}

impl Python {
    fn at(program: PathBuf) -> Option<Self> {
        is_executable(&program).then(|| Self::found(program))
    }

    fn found(program: PathBuf) -> Self {
        let env = program.parent().and_then(Path::parent);
        let env = env.filter(|env| env.join("pyvenv.cfg").is_file());
        let env = env.map(Path::to_owned);
        Self { program, env }
    }

    fn of(env: &Path) -> Option<Self> {
        let (folder, name) = if cfg!(windows) {
            ("Scripts", "python.exe")
        } else {
            ("bin", "python")
        };
        Self::at(env.join(folder).join(name))
    }
}

impl<'a> Search<'a> {
    pub(crate) fn of(
        suite: &'a Suite,
        run: &'a Run,
        root: &'a Path,
        var: &'a dyn Fn(&str) -> Option<String>,
        ask: &'a dyn Fn(&ToolQuery) -> Result<String, String>,
    ) -> Self {
        let (cwd, executable) = (
            run.cwd.as_deref().unwrap_or(root),
            suite.executable.as_deref(),
        );
        Self {
            root,
            cwd,
            executable,
            var,
            ask,
        }
    }

    /// The first Python that the project, then the shell, names.
    pub(crate) fn find(&self) -> Result<Python, String> {
        if let Some(program) = self.executable {
            let none = || format!("`executable` names no program: {}", program.display());
            return Python::at(program.to_owned()).ok_or_else(none);
        }
        if let Some(python) = self.in_project() {
            return Ok(python);
        }
        let lock = self.lock();
        if lock.is_some_and(|(name, ..)| name == "poetry.lock")
            && let Ok(said) = (self.ask)(&self.poetry())
            && let Some(python) = Python::at(PathBuf::from(said.trim()))
        {
            return Ok(python);
        }
        if let Some(python) = self.active() {
            return Ok(python);
        }
        if let Some((lock, install, _)) = lock {
            let why = "is here but the project has no Python environment";
            return Err(format!("`{lock}` {why}. Run `{install}`"));
        }
        let path = (self.var)("PATH").unwrap_or_default();
        let found = ["python3", "python"]
            .into_iter()
            .find_map(|name| which(self.cwd, path.as_ref(), name));
        found.map(Python::found).ok_or_else(|| {
            "the project has no Python environment and PATH has no Python. Make one with \
             `python3 -m venv .venv`, or name it with `executable`"
                .to_owned()
        })
    }

    /// The command that adds pytest to the environment of `python`. One that other projects share
    /// takes no package of this one, so the command makes an environment first.
    pub(crate) fn installs_pytest(&self, python: &Python) -> String {
        let pip = || match &python.env {
            Some(_) => format!("{} -m pip install pytest", python.program.display()),
            None if cfg!(windows) => {
                r"python -m venv .venv && .venv\Scripts\python -m pip install pytest".to_owned()
            }
            None => "python3 -m venv .venv && .venv/bin/python -m pip install pytest".to_owned(),
        };
        self.lock().map_or_else(pip, |(.., add)| add.to_owned())
    }

    /// The folders from the working folder up to the project root.
    fn folders(&self) -> impl Iterator<Item = &Path> {
        let inside = |folder: &&Path| folder.starts_with(self.root);
        self.cwd.ancestors().take_while(inside)
    }

    fn in_project(&self) -> Option<Python> {
        let uv = (self.var)("UV_PROJECT_ENVIRONMENT").filter(|name| !name.is_empty());
        let names = [uv.as_deref(), Some(".venv"), Some("venv")];
        let mut envs = self
            .folders()
            .flat_map(|folder| names.into_iter().flatten().map(|name| folder.join(name)));
        envs.find_map(|env| Python::of(&env))
    }

    fn lock(&self) -> Option<(&'static str, &'static str, &'static str)> {
        let here = |folder: &Path| LOCKS.into_iter().find(|lock| folder.join(lock.0).is_file());
        self.folders().find_map(here)
    }

    fn poetry(&self) -> ToolQuery {
        ToolQuery {
            program: "poetry".to_owned(),
            args: ["env", "info", "--executable"].map(str::to_owned).to_vec(),
            cwd: self.cwd.to_owned(),
        }
    }

    /// The environment the shell has active, unless it is another checkout's. Its packages would
    /// test that checkout's code.
    fn active(&self) -> Option<Python> {
        let own = |env: &PathBuf| {
            let checkout = env.parent().and_then(fastgate_workspace::git::checkout_top);
            checkout.is_none_or(|checkout| self.root.starts_with(checkout))
        };
        let envs = ["VIRTUAL_ENV", "CONDA_PREFIX"]
            .into_iter()
            .filter_map(self.var);
        envs.map(PathBuf::from)
            .filter(own)
            .find_map(|env| Python::of(&env))
    }
}

#[cfg(test)]
mod tests;
