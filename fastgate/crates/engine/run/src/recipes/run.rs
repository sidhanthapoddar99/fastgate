//! The commands of one block, one after the other, and its cleanup at the end.

use super::make::{Making, environment};
use super::record::Open;
use super::request;
use fastgate_base::time::now_ms;
use fastgate_exec::process::capture::{Failed, ObservedExit, Sink};
use fastgate_workspace::config::{Block, Config, Filled};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the cleanup of one block may take.
const CLEANUP: Duration = Duration::from_secs(120);
/// How long the last lines of a command may take to arrive once its processes are gone.
const LAST_LINES: Duration = Duration::from_secs(5);

/// How a block's commands ended.
pub(super) struct Ended {
    /// `None` after a good end. Then the reason, or `Some(None)` when its log says it.
    pub(super) why: Option<Option<String>>,
    pub(super) started_ms: u64,
    pub(super) wall: Duration,
    pub(super) log: PathBuf,
}

pub(super) struct Runner<'a> {
    root: &'a Path,
    config: &'a Config,
    making: &'a Making<'a>,
}

/// One command's end that is not good: the reason, or `None` when its own output says it.
type Bad = Option<String>;

impl<'a> Runner<'a> {
    pub(super) fn new(root: &'a Path, config: &'a Config, making: &'a Making<'a>) -> Self {
        Self {
            root,
            config,
            making,
        }
    }

    pub(super) fn run(&self, name: &str, block: &Block, open: Open) -> Ended {
        let started_ms = now_ms();
        let started = Instant::now();
        let file = format!("recipe.{name}.log");
        let log = self.making.dir.path().join(&file);
        let why = match self.making.dir.new_file(&file) {
            Ok(writer) => self.all(block, &open, &writer).err(),
            Err(why) => Some(Some(format!("its log could not be made: {why}"))),
        };
        Ended {
            why,
            started_ms,
            wall: started.elapsed(),
            log,
        }
    }

    /// Cleans up what a run before left, runs the commands, and cleans up again.
    fn all(&self, block: &Block, open: &Open, log: &File) -> Result<(), Bad> {
        if let Some(left) = &open.left {
            self.cleanup(block, left, log)?;
        }
        let given = open.given.as_ref().map_err(|why| Some(why.clone()))?;
        let until = Instant::now() + block.limit;
        let ran = self.commands(block, given, log, until);
        let cleaned = self.cleanup(block, given, log);
        ran.and(cleaned)
    }

    fn commands(
        &self,
        block: &Block,
        given: &BTreeMap<String, String>,
        log: &File,
        until: Instant,
    ) -> Result<(), Bad> {
        let filled = self.filled(block, given)?;
        let env = self.environment(&filled);
        for words in &filled.run {
            self.one(block, (words, &env), log, until).map_err(|why| {
                let over = Instant::now() >= until;
                let limit = block.limit.as_secs_f64();
                over.then(|| format!("it ran past its limit of {limit}s"))
                    .or(why)
            })?;
        }
        Ok(())
    }

    fn cleanup(
        &self,
        block: &Block,
        given: &BTreeMap<String, String>,
        log: &File,
    ) -> Result<(), Bad> {
        let filled = self.filled(block, given)?;
        let env = self.environment(&filled);
        let until = Instant::now() + CLEANUP;
        let mut first = Ok(());
        // Each one runs, because a later one can still free what the first could not.
        for words in &filled.cleanup {
            let ended = self.one(block, (words, &env), log, until);
            let told = |why: Bad| {
                let why = why.unwrap_or_else(|| "its log says why".into());
                Some(format!("its cleanup `{}` failed: {why}", words[0]))
            };
            first = first.and(ended.map_err(told));
        }
        request::give_back(given, block);
        first
    }

    fn filled(&self, block: &Block, given: &BTreeMap<String, String>) -> Result<Filled, Bad> {
        let project = self
            .root
            .to_str()
            .ok_or_else(|| Some("the project's path is no text".to_owned()))?;
        block.filled(project, given).map_err(Some)
    }

    /// A block's own variables win over what the grant says.
    fn environment(&self, filled: &Filled) -> BTreeMap<String, String> {
        let mut env: BTreeMap<_, _> = self.making.env.iter().cloned().collect();
        env.extend(environment(self.config, filled));
        env
    }

    fn one(
        &self,
        block: &Block,
        (words, env): (&[String], &BTreeMap<String, String>),
        log: &File,
        until: Instant,
    ) -> Result<(), Bad> {
        let command = self.command(block, words, env).map_err(Some)?;
        let (sink, last) = self.lines(log).map_err(Some)?;
        let mut stop = |_| (self.making.stopped)() || Instant::now() >= until;
        let left = until.saturating_duration_since(Instant::now());
        let session = self.making.session;
        let ran =
            session.run_redirected_observed(&command, left, sink, self.making.check, &mut stop);
        let _ = last.recv_timeout(LAST_LINES);
        match ran.exit {
            Ok(ObservedExit::Exited(Some(0))) => Ok(()),
            Ok(ObservedExit::Exited(Some(code))) => {
                self.note(log, &format!("`{}` ended with status {code}", words[0]));
                Err(None)
            }
            Ok(ObservedExit::Exited(None)) => Err(Some(format!("a signal ended `{}`", words[0]))),
            Ok(ObservedExit::Stopped) => Err(Some("it was stopped".into())),
            Err(why) => Err(Some(failed(&words[0], why))),
        }
    }

    fn command(
        &self,
        block: &Block,
        words: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Command, String> {
        let folder = self.root.join(&block.root);
        if !folder.is_dir() {
            return Err(format!("its folder `{}` is not there", block.root));
        }
        let search = env
            .get("PATH")
            .ok_or("there is no `PATH` to find its programs with")?;
        let program = crate::resource_command::executable(&folder, search.as_ref(), &words[0]);
        let program = program.ok_or_else(|| format!("the program `{}` was not found", words[0]))?;
        let mut command = Command::new(program);
        // The supervisor takes over each variable that is not named here.
        for (name, _) in std::env::vars_os() {
            command.env_remove(name);
        }
        command.current_dir(folder).envs(env).args(&words[1..]);
        Ok(command)
    }

    /// Writes what a command prints to its log, without the secrets that the run knows.
    fn lines(&self, log: &File) -> Result<(Sink, mpsc::Receiver<()>), String> {
        let told = |why: std::io::Error| format!("its output could not be kept: {why}");
        let (reader, writer) = std::io::pipe().map_err(told)?;
        let mut log = log.try_clone().map_err(told)?;
        let redactor = self.making.redactor.clone();
        let (send, last) = mpsc::channel();
        let pump = move || {
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            while reader
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0)
            {
                let text = redactor.apply(&String::from_utf8_lossy(&line));
                let _ = log.write_all(text.as_bytes());
                line.clear();
            }
            let _ = send.send(());
        };
        let thread = std::thread::Builder::new().name("recipe-output".into());
        thread.spawn(pump).map_err(told)?;
        Ok((Sink::Piped(writer), last))
    }

    fn note(&self, mut log: &File, text: &str) {
        let _ = writeln!(log, "{}", self.making.redactor.apply(text));
    }
}

fn failed(program: &str, why: Failed) -> String {
    match why {
        Failed::Start(why) => format!("`{program}` could not start: {why}"),
        Failed::Refused(why) | Failed::NoRoom(why) => why.cause,
        Failed::Timeout(_) => "it ran past its limit".into(),
        Failed::Incomplete(why) => format!(
            "`{program}` ended and left something behind ({}): {why}",
            fastgate_diag::codes::run::NO_GUARD.id
        ),
        Failed::InvalidText => format!("the output of `{program}` could not be read"),
    }
}
