//! The reporters under the real tools. Each tool's location comes from a variable, because
//! fastgate installs none: `FG_EVENTS_PYTHON` is a Python with pytest and pytest-xdist, and
//! `FG_EVENTS_VITEST` and `FG_EVENTS_JEST` are `node_modules` folders. A checkout for Node is made
//! beside its `node_modules`, where Node looks for packages.

use super::tests::results;
use super::*;
use crate::Reported;
use serde_json::Value;
use std::process::{Child, Command, Stdio};

const REPORTERS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../reporters");

mod python;
mod script;

struct Project(tempfile::TempDir);

struct Ran {
    success: bool,
    events: Vec<Event>,
    end: Result<End, Fault>,
    running: Vec<String>,
}

impl Ran {
    #[track_caller]
    fn has(&self, expected: &[(&str, Reported, Option<usize>)]) {
        let own = |(id, reported, retries): &(&str, _, _)| ((*id).to_owned(), *reported, *retries);
        assert_eq!(
            results(&self.events),
            expected.iter().map(own).collect::<Vec<_>>()
        );
    }

    /// The run cannot pass, and says why.
    #[track_caller]
    fn faulty(&self, why: &str) {
        match &self.end {
            Err(Fault::Tool(said)) => assert!(said.join("\n").contains(why), "{said:?}"),
            other => panic!("{other:?}"),
        }
    }
}

fn ended((mut child, events): (Child, PathBuf)) -> Ran {
    let success = child.wait().unwrap().success();
    let (mut stream, mut seen) = (Events::follow(&events), Vec::new());
    let end = stream.finish(&mut |event| seen.push(event));
    let running = stream.running().map(|key| key.id().0).collect();
    Ran {
        success,
        events: seen,
        end,
        running,
    }
}

fn tool(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} names no tool"))
        .into()
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::beside(&std::env::temp_dir().join("x"), files)
    }

    fn beside(modules: &Path, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("live")
            .tempdir_in(modules.parent().unwrap())
            .unwrap();
        for (name, text) in files {
            let path = dir.path().join("checkout").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(dir)
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("checkout").canonicalize().unwrap()
    }

    /// A pytest process for one job, with a new event file.
    fn pytest(&self, name: &str, mut job: Value, args: &[&str]) -> (Child, PathBuf) {
        job["root"] = self.root().to_str().unwrap().into();
        let (file, events) = (
            self.0.path().join(name),
            self.0.path().join(format!("{name}.events")),
        );
        std::fs::write(&file, job.to_string()).unwrap();
        let _ = std::fs::remove_file(&events);
        let mut command = Command::new(tool("FG_EVENTS_PYTHON"));
        command
            .args([Path::new(REPORTERS).join("pytest/run.py"), file])
            .args([
                "--",
                "-p",
                "no:cacheprovider",
                "-q",
                "--continue-on-collection-errors",
            ])
            .args(args)
            .env("PYTHONDONTWRITEBYTECODE", "1");
        (self.start(command, &events), events)
    }

    fn run_pytest(&self, job: Value, args: &[&str]) -> Ran {
        ended(self.pytest("job", job, args))
    }

    fn start(&self, mut command: Command, events: &Path) -> Child {
        // The shell's own settings for fastgate are none of the reporter's doing.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("FASTGATE_") {
                command.env_remove(name);
            }
        }
        command.current_dir(self.root()).env(EVENTS_ENV, events);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.spawn().unwrap()
    }
}

fn ran_end(events: &[Event]) -> End {
    match events.last() {
        Some(Event::End(end)) => *end,
        other => panic!("{other:?}"),
    }
}
