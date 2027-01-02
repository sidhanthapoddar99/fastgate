//! The commands of one block, one after the other, and its cleanup at the end.

use super::Blocks;
use super::make::Making;
use super::record::Open;
use crate::requested;
use fastgate_base::env::RUN_DIR_ENV;
use fastgate_base::time::now_ms;
use fastgate_exec::process::capture::{Failed, ObservedExit, Sink};
use fastgate_workspace::config::{Block, Filled};
use std::cell::Cell;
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
    pub(super) folder: Option<super::folder::Report>,
    pub(super) why: Option<Option<String>>,
    pub(super) started_ms: u64,
    pub(super) wall: Duration,
    pub(super) threads: Option<usize>,
    pub(super) cpu: Option<Duration>,
    pub(super) log: PathBuf,
}

pub(super) struct Runner<'a> {
    blocks: &'a Blocks<'a>,
    making: &'a Making<'a>,
    width: Option<usize>,
    usage: Cell<Option<(Duration, Duration)>>,
}

/// Where one run of a block writes that is no part of the project.
#[derive(Clone, Copy)]
struct Place<'a> {
    log: &'a File,
    /// `$FASTGATE_RUN_DIR` of its commands.
    folder: &'a Path,
}

/// One command's end that is not good: the reason, or `None` when its own output says it.
type Bad = Option<String>;

impl<'a> Runner<'a> {
    pub(super) fn new(
        blocks: &'a Blocks<'a>,
        making: &'a Making<'a>,
        width: Option<usize>,
    ) -> Self {
        Self {
            blocks,
            making,
            width,
            usage: Cell::new(Some((Duration::ZERO, Duration::ZERO))),
        }
    }

    pub(super) fn run(&self, name: &str, block: &Block, open: Open) -> Ended {
        let started_ms = now_ms();
        let started = Instant::now();
        let file = format!("recipe.{name}.log");
        let log = self.making.dir.path().join(&file);
        let mut folder = None;
        let why = match self.making.dir.new_file(&file) {
            Ok(writer) => self
                .with_folder(name, block, (&open, &writer), &mut folder)
                .err(),
            Err(why) => Some(Some(format!("its log could not be made: {why}"))),
        };
        // Compare the same intervals. Setup and retirement add no command CPU time.
        let measured = self.usage.get().filter(|(_, wall)| !wall.is_zero());
        let threads = measured
            .filter(|(cpu, _)| !cpu.is_zero())
            .map(|(cpu, wall)| cpu.as_nanos().div_ceil(wall.as_nanos()) as usize);
        Ended {
            folder,
            why,
            started_ms,
            threads,
            cpu: measured.map(|(cpu, _)| cpu),
            wall: started.elapsed(),
            log,
        }
    }

    /// The run, with a folder for the commands' own files that is gone afterwards.
    fn with_folder(
        &self,
        name: &str,
        block: &Block,
        (open, log): (&Open, &File),
        report: &mut Option<super::folder::Report>,
    ) -> Result<(), Bad> {
        let folder = self.making.dir.claim_child(&format!("recipe.{name}.files"));
        let folder = folder.map_err(|why| Some(format!("its folder could not be made: {why}")))?;
        let place = Place {
            log,
            folder: folder.path(),
        };
        let ended = match block.ram_folder.as_deref() {
            Some(variable) => self.in_cache((name, variable), block, open, place, report),
            None => self.all(block, open, place),
        };
        let _ = std::fs::remove_dir_all(folder.path());
        ended
    }

    fn in_cache(
        &self,
        (name, variable): (&str, &str),
        block: &Block,
        open: &Open,
        place: Place<'_>,
        report: &mut Option<super::folder::Report>,
    ) -> Result<(), Bad> {
        let relative = block.ram_directory(self.blocks.root).map_err(Some)?;
        let cache =
            super::folder::Place::new(name, relative, open.folder.clone(), self.making.folders);
        let mut bound;
        let block = if let Some(dir) = cache.directory() {
            let value = dir
                .to_str()
                .ok_or_else(|| Some("the RAM path is not text".into()))?;
            bound = block.clone();
            bound.env.insert(variable.into(), value.into());
            &bound
        } else {
            block
        };
        let result = self.all(block, open, place);
        let usage = cache.finish(result.is_ok());
        let over = usage
            .files
            .as_ref()
            .is_some_and(|files| files.occupied_bytes > files.capacity_bytes);
        *report = Some(usage);
        result?;
        if over {
            return Err(Some("the recipe exceeded its RAM cache reservation".into()));
        }
        Ok(())
    }

    /// Cleans up what a run before left, runs the commands, and cleans up again.
    fn all(&self, block: &Block, open: &Open, place: Place<'_>) -> Result<(), Bad> {
        if let Some(left) = &open.left {
            // The run that made it is gone, and maybe what it made too. This run has other values.
            if let Err(why) = self.cleanup(block, left, place) {
                self.note(place.log, &why.unwrap_or_default());
            }
        }
        let given = open.given.as_ref().map_err(|why| Some(why.clone()))?;
        let until = Instant::now() + block.limit;
        let ran = self.commands(block, given, place, until);
        let cleaned = self.cleanup(block, given, place);
        ran.and(cleaned)
    }

    fn commands(
        &self,
        block: &Block,
        given: &BTreeMap<String, String>,
        place: Place<'_>,
        until: Instant,
    ) -> Result<(), Bad> {
        let filled = self.filled(block, given)?;
        let env = self.environment(&filled, place);
        let stopped = || (self.making.stopped)() || Instant::now() >= until;
        for words in &filled.run {
            let ended = self.one(
                block,
                (words, &env),
                place,
                (until, &stopped),
                self.making.check,
            );
            ended.map_err(|why| {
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
        place: Place<'_>,
    ) -> Result<(), Bad> {
        let filled = self.filled(block, given)?;
        let env = self.environment(&filled, place);
        let until = Instant::now() + CLEANUP;
        // A run that somebody stops still cleans up.
        let over = || Instant::now() >= until;
        let mut first = Ok(());
        // Each one runs, because a later one can still free what the first could not.
        for words in &filled.cleanup {
            let ended = self.one(
                block,
                (words, &env),
                place,
                (until, &over),
                self.making.cleanup_check,
            );
            let told = |why: Bad| {
                let why = why.unwrap_or_else(|| "its log says why".into());
                Some(format!("its cleanup `{}` failed: {why}", words[0]))
            };
            first = first.and(ended.map_err(told));
        }
        requested::give_back(&block.request, given);
        first
    }

    fn filled(&self, block: &Block, given: &BTreeMap<String, String>) -> Result<Filled, Bad> {
        let project = self
            .blocks
            .root
            .to_str()
            .ok_or_else(|| Some("the project's path is no text".to_owned()))?;
        block.filled(project, given).map_err(Some)
    }

    /// A block's own variables win over what the grant says.
    fn environment(&self, filled: &Filled, place: Place<'_>) -> BTreeMap<String, String> {
        let mut env: BTreeMap<_, _> =
            (self.making.env)(self.width.unwrap_or(self.making.width) as u32)
                .into_iter()
                .collect();
        env.extend(self.blocks.environment(filled));
        let folder = place.folder.to_string_lossy().into_owned();
        env.insert(RUN_DIR_ENV.into(), folder);
        env
    }

    fn one(
        &self,
        block: &Block,
        (words, env): (&[String], &BTreeMap<String, String>),
        place: Place<'_>,
        (until, over): (Instant, &dyn Fn() -> bool),
        check: fastgate_exec::process::capture::WorkCheck<'_>,
    ) -> Result<(), Bad> {
        let command = self.command(block, words, env).map_err(Some)?;
        let (sink, last) = self.lines(place.log).map_err(Some)?;
        let mut stop = |_| over();
        let left = until.saturating_duration_since(Instant::now());
        let session = self.making.session;
        let mut cpu = None;
        let ran = session.run_counted(&command, left, sink, check, &mut stop, Some(&mut cpu));
        self.usage.set(
            self.usage
                .get()
                .zip(cpu.zip(ran.wall))
                .map(|((work, time), (cpu, wall))| (work + cpu, time + wall)),
        );
        let _ = last.recv_timeout(LAST_LINES);
        match ran.exit {
            Ok(ObservedExit::Exited(Some(0))) => Ok(()),
            Ok(ObservedExit::Exited(Some(code))) => {
                self.note(
                    place.log,
                    &format!("`{}` ended with status {code}", words[0]),
                );
                Err(None)
            }
            Ok(ObservedExit::Exited(None)) => Err(Some(format!("a signal ended `{}`", words[0]))),
            Ok(ObservedExit::Stopped) => Err(Some("it was stopped".into())),
            Err(why) => {
                let text = failed(&words[0], why);
                self.note(place.log, &text);
                Err(Some(text))
            }
        }
    }

    fn command(
        &self,
        block: &Block,
        words: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Command, String> {
        let folder = self.blocks.root.join(&block.root);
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
            fastgate_diag::codes::run::INTERRUPTED.id
        ),
        Failed::InvalidText => format!("the output of `{program}` could not be read"),
    }
}
