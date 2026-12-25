//! Runs the commands of a service, and reads what they wrote for the tests.
use super::{COPIES, Env, Told, UNNAMED, WRITTEN};
use crate::{
    machine::WorkCheck,
    requested,
    resource_command::{command, program},
    session::resources::{
        Server,
        fault::{ResourceFault, Result},
        worker::{OUTPUT, Worker},
    },
};
use fastgate_base::{fs::regular, process::Identity};
use fastgate_workspace::config::keys::{
    resource::{ResourceCommand, ResourceDef},
    service::ServiceDef,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// How long a service may take to answer after its commands started it.
const ANSWER: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_millis(50);

/// One fresh copy: the file with what was written for it, which stays until the copy has ended.
#[derive(Clone, Debug, Default)]
pub(in crate::session::resources) struct Fresh {
    pub(super) file: Option<PathBuf>,
    pub(in crate::session::resources) written: Env,
}

/// What the commands of one phase may write for the tests.
#[derive(Clone, Copy)]
pub(super) enum Out<'a> {
    Nothing,
    One(&'a Path),
    /// One file for each of so many copies, called like this one with `.1` and up after it.
    Each(&'a Path, u32),
}

impl Worker<'_> {
    /// Runs `lines` in their order, within the service's own `limit`. Gives the kill for memory that
    /// one of them reports although it passed.
    pub(super) fn lines(
        &mut self,
        lines: &[ResourceCommand],
        told: &Told,
        out: (Out<'_>, bool),
        check: &WorkCheck,
    ) -> Result<Option<ResourceFault>> {
        let whole = self.until;
        let own = told
            .limit
            .and_then(|limit| Instant::now().checked_add(limit));
        self.until = own.map_or(whole, |own| own.min(whole));
        let done = self.each(lines, told, out, check);
        self.until = whole;
        done
    }

    fn each(
        &mut self,
        lines: &[ResourceCommand],
        told: &Told,
        (out, calm): (Out<'_>, bool),
        check: &WorkCheck,
    ) -> Result<Option<ResourceFault>> {
        let mut kill = None;
        let owner = Identity::this().map_err(|_| "cannot tell this process")?;
        let mut env = told.env.clone();
        env.insert("FASTGATE_OWNER_PID".into(), owner.pid.to_string());
        env.insert(
            "FASTGATE_OWNER_BIRTH".into(),
            owner.birth.number().to_string(),
        );
        if let Out::Each(_, copies) = out {
            env.insert("FASTGATE_COPIES".into(), copies.to_string());
        }
        let vars = fastgate_workspace::config::keys::resource::Bindings {
            output: match out {
                Out::Nothing => Some("/dev/null"),
                Out::One(file) | Out::Each(file, _) => file.to_str(),
            },
            ..told.bindings(self.dir)
        };
        for line in lines {
            let tool = program(self.root, line, &env, &vars)?;
            let child = command(self.root, line, &tool, &env, &vars)?;
            if line.background.as_ref().is_some_and(|b| b.value) {
                self.stay(line, child, check)?;
                continue;
            }
            let child = if calm { yielding(child) } else { child };
            let done = self.execute(line, &child, &**check);
            if let Out::One(file) = out {
                // A command can fail after it wrote a secret, and print it too.
                env.extend(self.written(file)?);
            }
            let told = done.map_err(|why| why.within(|why| format!("`{}`: {why}", said(line))))?;
            kill = kill.or(told);
        }
        Ok(kill)
    }

    fn stay(&mut self, line: &ResourceCommand, child: Command, check: &WorkCheck) -> Result<()> {
        if !self.capture.can_overlap() {
            return Err("a program in the background needs an isolation of its own".into());
        }
        self.servers.push(Server::start(
            self.capture.clone(),
            child,
            check.clone(),
            self.server_until,
            self.uncertain.clone(),
            true,
            (self.name, line.run.source.to_string()),
        )?);
        Ok(())
    }

    /// What stands in `file`, whose secrets are hidden from now on.
    fn written(&self, file: &Path) -> Result<Env> {
        let bytes = regular::read(file, WRITTEN)
            .map_err(|_| "what a service's command wrote for the tests cannot be read")?;
        let bytes = bytes.unwrap_or_default();
        self.publishing(&bytes, self.held.last())?;
        let text = std::str::from_utf8(&bytes).map_err(|_| "`$FASTGATE_ENV` holds no text")?;
        let mut env = Env::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let (name, value) = line
                .split_once('=')
                .ok_or_else(|| format!("`{line}` in `$FASTGATE_ENV` is no NAME=value"))?;
            if !fastgate_base::env::resource_output_name(name) || value.contains(['\0', '\r']) {
                return Err(format!("`{name}` in `$FASTGATE_ENV` cannot be set for a test").into());
            }
            env.insert(name.into(), value.into());
        }
        Ok(env)
    }

    /// Runs the service's `run`, and gives what it wrote.
    pub(in crate::session::resources) fn begin(
        &mut self,
        lines: &[ResourceCommand],
        told: &Told,
        check: &WorkCheck,
    ) -> Result<Env> {
        let name = format!("{OUTPUT}run");
        let file = self.dir.path().join(&name);
        self.lines(lines, told, (Out::One(&file), false), check)?;
        let written = self.written(&file)?;
        self.dir.remove(&name)?;
        Ok(written)
    }

    /// Whether the service is there: its `ready`, or else an answer at each port it asked for. One
    /// that was `started` just now gets time.
    pub(in crate::session::resources) fn there(
        &mut self,
        spec: &ResourceDef,
        (service, values): (&ServiceDef, &super::Values),
        told: &Told,
        started: bool,
        check: &WorkCheck,
    ) -> Result<()> {
        let until = self.until.min(Instant::now() + ANSWER);
        let name = format!("{OUTPUT}ready");
        let file = self.dir.path().join(&name);
        loop {
            let out = (Out::One(&file), false);
            let answer = match spec.ready.is_empty() {
                false => self.lines(&spec.ready, told, out, check).map(drop),
                true => silent(service, values),
            };
            self.dir.remove(&name)?;
            let Err(why) = answer else { return Ok(()) };
            let unsure = self.uncertain.load(std::sync::atomic::Ordering::Acquire);
            if !started || unsure || Instant::now() >= until {
                return Err(why.within(|why| format!("`{}` is not ready. {why}", service.name)));
            }
            self.remaining()?;
            std::thread::sleep(AGAIN);
        }
    }

    /// Makes `count` fresh copies with one call of `refresh`. A service that makes several gives as
    /// many of them as it could.
    pub(in crate::session::resources) fn fresh(
        &mut self,
        spec: &ResourceDef,
        service: &ServiceDef,
        told: &Told,
        (count, calm): (u32, bool),
        check: &WorkCheck,
    ) -> Result<Vec<Fresh>> {
        if spec.start.value.is_empty() {
            return Ok(vec![Fresh::default()]);
        }
        let folder = self.dir.path().join(COPIES);
        match std::fs::create_dir(&folder) {
            Err(why) if why.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err("cannot make a folder for fresh copies".into());
            }
            _ => {}
        }
        let file = folder.join(fastgate_base::RunId::generate().as_str());
        let out = match service.several {
            true => Out::Each(&file, count),
            false => Out::One(&file),
        };
        self.lines(&spec.start.value, told, (out, calm), check)
            .map_err(|why| why.within(|why| format!("`refresh` of `{}`: {why}", service.name)))?;
        if !service.several {
            let written = self.written(&file)?;
            // Its `cleanup` runs once for each file, so one stays also when there was nothing to write.
            if written.is_empty() {
                std::fs::write(&file, UNNAMED).map_err(|_| "cannot note a fresh copy")?;
            }
            return Ok(vec![Fresh {
                file: Some(file),
                written,
            }]);
        }
        let mut made = Vec::new();
        for number in 1..=count {
            let mut file = file.clone().into_os_string();
            file.push(format!(".{number}"));
            let file = PathBuf::from(file);
            if file.exists() {
                made.push(Fresh {
                    written: self.written(&file)?,
                    file: Some(file),
                });
            }
        }
        if made.is_empty() {
            return Err(format!(
                "`refresh` of `{}` wrote no `$FASTGATE_ENV.1`, so there is no fresh copy",
                service.name
            )
            .into());
        }
        Ok(made)
    }

    /// Ends one copy with the variables that were written for it. A command that ends it well can
    /// still say that the service was killed for memory, which only it sees.
    pub(in crate::session::resources) fn end(
        &mut self,
        spec: &ResourceDef,
        told: &Told,
        copy: &Fresh,
        check: &WorkCheck,
    ) -> Result<Option<ResourceFault>> {
        let Some(file) = &copy.file else {
            return Ok(None);
        };
        let mut told = told.clone();
        told.env.extend(copy.written.clone());
        let kill = self.lines(&spec.stop, &told, (Out::Nothing, true), check)?;
        std::fs::remove_file(file).map_err(|_| "cannot forget a copy that ended")?;
        Ok(kill)
    }
}

/// Why a service without a `ready` seems not to be there.
fn silent(service: &ServiceDef, values: &super::Values) -> Result<()> {
    let mut ports = values.ports(service);
    match ports.find(|port| !requested::answers(port)) {
        Some(port) => Err(ResourceFault::from(format!(
            "Nothing answers at port {port}"
        ))),
        None => Ok(()),
    }
}

/// `command` at a low priority, so that what the tests do goes first.
fn yielding(command: Command) -> Command {
    let words = fastgate_exec::producer::yielding();
    let Some((first, rest)) = words.split_first() else {
        return command;
    };
    let mut calm = Command::new(first);
    calm.args(rest)
        .arg(command.get_program())
        .args(command.get_args());
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => calm.env(name, value),
            None => calm.env_remove(name),
        };
    }
    if let Some(folder) = command.get_current_dir() {
        calm.current_dir(folder);
    }
    calm
}

/// A line as its author wrote it, short enough for a message.
fn said(line: &ResourceCommand) -> String {
    let words = line.run.value.join(" ");
    match words.char_indices().nth(120) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}
