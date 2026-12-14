use super::*;
use std::cell::RefCell;
use std::fs;

/// A project folder, and what the search asks of the world.
struct World {
    dir: tempfile::TempDir,
    vars: Vec<(&'static str, String)>,
    asked: RefCell<Vec<String>>,
    poetry: Option<String>,
}

impl World {
    fn new(files: &[&str]) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let world = Self {
            dir,
            vars: Vec::new(),
            asked: RefCell::default(),
            poetry: None,
        };
        files
            .iter()
            .for_each(|file| world.file(&format!("checkout/{file}")));
        fs::create_dir_all(world.at("checkout/pkg")).expect("a package folder");
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn file(&self, path: &str) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(&path, "").expect("a file");
    }

    /// An environment made the way its tool does, below `path`.
    fn env(&self, path: &str) {
        let program = if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        };
        self.file(&format!("{path}/pyvenv.cfg"));
        self.program(&format!("{path}/{program}"));
    }

    fn program(&self, path: &str) {
        self.file(path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(self.at(path), mode).expect("a program");
        }
    }

    fn find(&self) -> Result<Option<PathBuf>, String> {
        let (root, cwd) = (self.at("checkout"), self.at("checkout/pkg"));
        let var = |name: &str| {
            let mut vars = self.vars.iter();
            vars.find(|(known, _)| *known == name)
                .map(|(_, value)| value.clone())
        };
        let ask = |query: &ToolQuery| {
            self.asked.borrow_mut().push(query.program.clone());
            self.poetry.clone().ok_or_else(|| "none".to_owned())
        };
        let search = Search {
            root: &root,
            cwd: &cwd,
            executable: None,
            var: &var,
            ask: &ask,
        };
        search.find().map(|python| python.env)
    }
}

#[test]
fn the_projects_own_environment_comes_first() {
    for (files, env) in [
        (vec!["uv.lock"], "checkout/.venv"),
        (vec!["poetry.lock"], "checkout/.venv"),
        (vec![], "checkout/venv"),
        (vec!["uv.lock"], "checkout/pkg/.venv"),
    ] {
        let mut world = World::new(&files);
        world.env(env);
        world.env("active");
        world
            .vars
            .push(("VIRTUAL_ENV", world.at("active").display().to_string()));
        assert_eq!(world.find(), Ok(Some(world.at(env))));
        assert!(world.asked.borrow().is_empty(), "a tool was started");
    }
}

#[test]
fn uv_may_name_another_folder() {
    let mut world = World::new(&["uv.lock"]);
    world.env("checkout/.venv");
    world.env("checkout/env-ci");
    world
        .vars
        .push(("UV_PROJECT_ENVIRONMENT", "env-ci".to_owned()));
    assert_eq!(world.find(), Ok(Some(world.at("checkout/env-ci"))));
}

#[test]
fn only_poetry_is_asked_where_its_environment_is() {
    let mut world = World::new(&["poetry.lock"]);
    world.env("cache/env");
    let program = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    world.poetry = Some(format!(
        "{}\n",
        world.at("cache/env").join(program).display()
    ));
    assert_eq!(world.find(), Ok(Some(world.at("cache/env"))));
    assert_eq!(*world.asked.borrow(), ["poetry"]);
}

#[test]
fn an_active_environment_counts_unless_it_is_another_checkouts() {
    let mut world = World::new(&[]);
    world.env("envs/shared");
    world.vars = vec![("VIRTUAL_ENV", world.at("envs/shared").display().to_string())];
    assert_eq!(world.find(), Ok(Some(world.at("envs/shared"))));
    world.file("other/.git");
    world.env("other/.venv");
    world.vars = vec![("VIRTUAL_ENV", world.at("other/.venv").display().to_string())];
    let why = world.find().expect_err("another checkout's packages");
    assert!(why.contains("no Python environment"), "{why}");
}

#[test]
fn a_lock_file_without_an_environment_names_the_one_command() {
    for (lock, command) in [
        ("uv.lock", "uv sync"),
        ("pdm.lock", "pdm install"),
        ("poetry.lock", "poetry install"),
    ] {
        let mut world = World::new(&[lock]);
        // The system's Python has none of the locked packages.
        world.program("bin/python3");
        world
            .vars
            .push(("PATH", world.at("bin").display().to_string()));
        let why = world.find().expect_err("no environment");
        assert!(
            why.contains(lock) && why.contains(&format!("Run `{command}`")),
            "{why}"
        );
        assert!(!world.asked.borrow().contains(&"uv".to_owned()));
    }
}

#[test]
#[cfg(unix)]
fn the_systems_python_is_the_last_choice() {
    let mut world = World::new(&[]);
    world.program("bin/python3");
    world
        .vars
        .push(("PATH", world.at("bin").display().to_string()));
    assert_eq!(world.find(), Ok(None));
}

/// Other projects use the system's Python too, so pytest goes into one of the project's own.
#[test]
#[cfg(unix)]
fn pytest_is_never_put_into_a_python_that_others_share() {
    let world = World::new(&[]);
    let search = Search {
        root: world.dir.path(),
        cwd: world.dir.path(),
        executable: None,
        var: &|_| None,
        ask: &|_| Err(String::new()),
    };
    let python = |env: Option<&str>| Python {
        program: "/p/bin/python".into(),
        env: env.map(Into::into),
    };
    assert_eq!(
        search.installs_pytest(&python(None)),
        "python3 -m venv .venv && .venv/bin/python -m pip install pytest"
    );
    assert_eq!(
        search.installs_pytest(&python(Some("/p"))),
        "/p/bin/python -m pip install pytest"
    );
}
