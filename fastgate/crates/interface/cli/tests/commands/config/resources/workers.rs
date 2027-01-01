//! What a run does with the services of a project, from their start to their end, and what it says
//! when one of them goes wrong.
use super::*;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

mod background;
mod cancelled;
mod cases;
mod changed;
mod full_disk;
mod held;
mod kept;
mod killed;
mod limits;
mod made;
mod narrowed;
mod room;
mod said;
mod service;
mod starts;
mod waited;

pub(super) type Env<'a> = &'a [(&'a str, &'a str)];

/// What the services of most fixtures are charged. They are small scripts, and the default of 1 GiB
/// for each of them would ask for more than the run of these tests may have left.
pub(super) const LIGHT_SERVICE: &str = "64MiB";
pub(super) const GC: &[&str] = &["resources", "gc", "--json"];

/// A project of these files with a home and a queue of its own. `ROOT` in a file is a folder beside
/// the project, where the scripts leave their marks.
pub(super) fn with_files(files: &[(&str, &str)], check: impl FnOnce(&Project, &Path, Env)) {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().to_str().unwrap();
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (*name, text.replace("ROOT", root)))
        .collect();
    let p = Project::new(&[(".fastgate/fastgate.yaml", "")]);
    for (name, text) in &files {
        common::write(p.dir.path(), name, text);
    }
    common::commit(p.dir.path(), "a service of the project");
    memory(&p, LIGHT_SERVICE);
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
        common::FIXED_QUEUE,
        (common::LIGHT_JOBS.0, "4096"),
    ];
    check(&p, state.path(), &env);
}

/// Sets how much memory each service may have.
fn memory(p: &Project, size: &str) {
    let text = format!("resources:\n  container-memory: {size}\n");
    common::write(p.home.path(), ".fastgate/fastgate.yaml", &text);
}

/// Changes a file of the project and commits it.
#[track_caller]
pub(super) fn edit(p: &Project, file: &str, from: &str, to: &str) {
    let text = fs::read_to_string(p.dir.path().join(file)).unwrap();
    assert!(text.contains(from), "no `{from}` in {file}: {text}");
    common::write(p.dir.path(), file, &text.replace(from, to));
    common::commit(p.dir.path(), "an edit");
}

/// The report of a command that ended well.
#[track_caller]
pub(super) fn passed(p: &Project, args: &[&str], env: Env) -> Value {
    let (doc, out) = p.json(args, env);
    assert!(out.status.success(), "{args:?}: {doc:#} {}", stderr(&out));
    doc
}

/// The report of a command that did not.
#[track_caller]
pub(super) fn failed(p: &Project, args: &[&str], env: Env) -> Value {
    let (doc, out) = p.json(args, env);
    assert!(!out.status.success(), "{args:?}: {doc:#}");
    doc
}

/// What the log of the first check of a report holds.
fn log_of(doc: &Value) -> String {
    let log = doc["targets"][0]["log"].as_str().expect("a log");
    fs::read_to_string(log).expect("the log is there")
}

/// The words after each `word` in the log of the scripts.
fn said(state: &Path, word: &str) -> Vec<String> {
    let log = fs::read_to_string(state.join("log")).unwrap_or_default();
    let lines = log.lines().filter_map(|line| line.split_once(' '));
    let own = lines.filter(|(first, _)| *first == word);
    own.map(|(_, rest)| rest.to_owned()).collect()
}

pub(super) fn mark(state: &Path, name: &str) {
    fs::write(state.join(name), "").unwrap();
}

pub(super) fn unmark(state: &Path, name: &str) {
    fs::remove_file(state.join(name)).unwrap();
}

fn value<'a>(env: Env<'a>, name: &str) -> &'a str {
    env.iter().find(|(known, _)| *known == name).unwrap().1
}

/// Calls `run` with the variables for a run that starts Cargo.
fn with_cargo(env: Env, run: impl FnOnce(Env)) {
    let homes = common::fixture::tool_homes();
    let homes = homes
        .iter()
        .map(|(name, path)| (*name, path.to_str().unwrap()));
    let toolchain = std::env::var("RUSTUP_TOOLCHAIN").ok();
    let toolchain = toolchain
        .iter()
        .map(|name| ("RUSTUP_TOOLCHAIN", name.as_str()));
    let all: Vec<_> = env.iter().copied().chain(homes).chain(toolchain).collect();
    run(&all);
}

/// The queue of the runs with `env`.
pub(super) fn queue(env: Env) -> fastgate_queue::Store {
    let runtime = Path::new(value(env, "FASTGATE_PRIVATE_QUEUE"));
    fastgate_queue::Store::at(&runtime.join("fastgate/queue")).unwrap()
}

/// How many services fastgate still keeps.
pub(super) fn kept(p: &Project, env: Env) -> usize {
    let (left, _) = p.json(&["resources", "status", "--json"], env);
    left["resources"].as_array().unwrap().len()
}

/// The folder of the only service that this home keeps.
pub(super) fn folder(p: &Project) -> PathBuf {
    let area = fs::read_dir(p.home.path().join(".fastgate/resources")).unwrap();
    let mut all = area.map(|entry| entry.unwrap().path());
    all.find(|path| path.join("data/values.json").exists())
        .expect("a kept service")
}

/// Cancels the only run of the queue.
pub(super) fn cancel(p: &Project, env: Env) {
    let queue = passed(p, &["queue", "--json"], env);
    let run = queue["queue"]["running"][0]["run"].as_str();
    let run = run.unwrap_or_else(|| panic!("no run: {queue:#}"));
    passed(p, &["queue", "cancel", run, "--json"], env);
}

/// A place where a script waits for the test.
pub(super) struct Barrier {
    listener: TcpListener,
    pub(super) port: u16,
    /// The line of a shell script that goes there.
    pub(super) line: String,
}

impl Barrier {
    pub(super) fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let line = format!(
            "python3 -c \"import socket; s=socket.create_connection(('127.0.0.1',{port}),40); \
             s.settimeout(None); s.sendall(b'x'); assert s.recv(1)\""
        );
        Self {
            listener,
            port,
            line,
        }
    }

    /// Waits until a script is there. It goes on once it gets a byte.
    pub(super) fn reached(&self) -> TcpStream {
        let (mut script, _) = self.listener.accept().unwrap();
        let mut byte = [0];
        let read = script.read_exact(&mut byte);
        read.expect("the command ended before a script was at the barrier");
        script
    }

    /// Starts fastgate, waits for a script, and kills the run while the script waits.
    pub(super) fn kills(&self, p: &Project, args: &[&str], env: Env) -> TcpStream {
        let runtime = Path::new(value(env, "FASTGATE_PRIVATE_QUEUE"));
        let mut run = common::fixture::command_in(p.dir.path(), p.home.path(), runtime);
        // Its home is the one of the other runs, below `HOME`.
        run.env_remove("FASTGATE_HOME");
        run.envs(env.iter().copied()).args(args);
        let mut run = common::busy::piped(&mut run);
        let mut script = None;
        self.listener.set_nonblocking(true).unwrap();
        common::busy::until_beside(&mut run, "a script is at the barrier", || {
            script = self.listener.accept().ok();
            script.is_some()
        });
        self.listener.set_nonblocking(false).unwrap();
        let (mut script, _) = script.expect("it came");
        script.read_exact(&mut [0]).unwrap();
        run.kill().unwrap();
        run.wait().unwrap();
        script
    }

    /// Does `work`, and then wakes a test that still waits for a script.
    pub(super) fn beside<T>(&self, work: impl FnOnce() -> T) -> T {
        let done = work();
        let _ = TcpStream::connect(self.listener.local_addr().unwrap());
        done
    }
}

pub(super) fn go_on(mut script: TcpStream) {
    script.write_all(b"x").unwrap();
}
