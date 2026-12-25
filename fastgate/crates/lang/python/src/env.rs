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

/// How a search reads a variable, asks a tool, and learns of a program fastgate hid.
pub(crate) type Asks<'a> = (
    &'a dyn Fn(&str) -> Option<String>,
    &'a dyn Fn(&ToolQuery) -> Result<String, String>,
    &'a dyn Fn(&str) -> Option<String>,
);

/// Where to look, and how to ask.
pub(crate) struct Search<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    /// The target's own `executable`.
    pub executable: Option<&'a Path>,
    /// A variable of the environment the tests get.
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub ask: &'a dyn Fn(&ToolQuery) -> Result<String, String>,
    /// Why the run must not start a program of this name from `PATH`: fastgate left the folder
    /// that holds it first out of the tests' `PATH`.
    pub hidden: &'a dyn Fn(&str) -> Option<String>,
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
        (var, ask, hidden): Asks<'a>,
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
            hidden,
        }
    }

    /// The first Python that the project, then the shell, names.
    pub(crate) fn find(&self) -> Result<Python, String> {
        if let Some(program) = self.executable {
            let none = || {
                format!(
                    "the config names a program that is not there: {}",
                    program.display()
                )
            };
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
        if let Some(python) = self.active()? {
            return Ok(python);
        }
        if let Some((lock, install, _)) = lock {
            let why = "is here but the project has no Python environment";
            return Err(format!("`{lock}` {why}. Run `{install}`"));
        }
        let path = (self.var)("PATH").unwrap_or_default();
        // Each name in turn, as the shell would: a kept `python3` ends the search before a
        // left-out `python` is asked about.
        for name in ["python3", "python"] {
            if let Some(why) = (self.hidden)(name) {
                return Err(why);
            }
            if let Some(found) = which(self.cwd, path.as_ref(), name) {
                return Ok(Python::found(found));
            }
        }
        Err(
            "the project has no Python environment and PATH has no Python. Make one with `python3 \
             -m venv .venv`, or name pytest's command with `run` below `tools.test` in \
             `.fastgate/languages/python.yaml`"
                .to_owned(),
        )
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
        ToolQuery::new("poetry", ["env", "info", "--executable"], self.cwd)
    }

    /// The environment the shell has active, unless it is another checkout's. Its packages would
    /// test that checkout's code. One of this project's whose path holds a name fastgate never
    /// opens, such as `.env`, is refused, as its `PATH` folder is, rather than passed over.
    fn active(&self) -> Result<Option<Python>, String> {
        let own = |env: &PathBuf| {
            let checkout = env.parent().and_then(fastgate_workspace::git::checkout_top);
            checkout.is_none_or(|checkout| self.root.starts_with(checkout))
        };
        for name in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
            let Some(env) = (self.var)(name).map(PathBuf::from).filter(own) else {
                continue;
            };
            if let Some(why) = fastgate_run::language::hidden_folder(&format!("`{name}`"), &env) {
                return Err(why);
            }
            if let Some(python) = Python::of(&env) {
                return Ok(Some(python));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
