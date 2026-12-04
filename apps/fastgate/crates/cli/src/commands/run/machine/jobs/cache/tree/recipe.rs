//! The launch inputs known before admission, shared by test lookup and recording.

mod environment;
mod launch;
pub(super) mod rust;

use super::super::lookup::Source;
use crate::commands::run::ordinary_cache;
use fastgate_config::{Loaded, Run, RunKind};
use fastgate_observe::QuestionLog;
use fastgate_run::command::per_file;
use fastgate_run::process::stable_temp::StableTemp;
use fastgate_tree::{Facts, Recipe, Value, forbidden};
use fastgate_walk::Roots;
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) struct Prepared {
    pub recipe: Recipe,
    pub roots: Roots,
    pub(super) temp: PathBuf,
    pub(super) scratch_key: String,
    pub(super) path_independent: bool,
    /// Known regular executables to enrol before launch. The walk proves the rest.
    pub launches: Vec<PathBuf>,
    launch_facts: [u8; 32],
    program: PathBuf,
    cwd: PathBuf,
}

impl Prepared {
    /// Whole commands launch one measured producer, including those that write JUnit.
    pub(super) fn verify_launches(&self, logs: &[QuestionLog]) -> Result<(), String> {
        let [log] = logs else {
            return Err("a whole command did not produce exactly one complete recording".into());
        };
        self.verify_launch(log)
    }

    fn verify_launch(&self, log: &QuestionLog) -> Result<(), String> {
        if log.root() != self.roots.checkout() || log.cwd() != self.cwd {
            return Err("the recorded command used a different checkout or directory".into());
        }
        if !log.stable_private_scratch() || log.private_scratch() != Some(self.temp.as_path()) {
            return Err("the test did not use its verified stable TMPDIR".into());
        }
        if log.recorded_launches() != Some([self.launch_facts].as_slice()) {
            return Err("the command's recorded launch facts did not match its recipe".into());
        }
        if launch::recorded_program(log).as_ref() != Some(&self.program) {
            return Err("the command did not start with the recipe's resolved launcher".into());
        }
        Ok(())
    }
}

pub(super) fn prepare(source: &Source<'_, '_>, target: &str) -> Result<Prepared, String> {
    let run = eligible(source, target)?;
    let RunKind::Command {
        argv,
        junit,
        threads,
    } = &run.kind
    else {
        return Err("the runner does not yet have a whole-target tree recipe".into());
    };
    let adapter = if *junit {
        "whole JUnit command v1"
    } else {
        "whole command v1"
    };
    let recipe = identity(target, run, adapter, threads.map(|width| width.get()), None)?;
    command(source, run, argv, *junit, target, target.to_owned(), recipe)
}

pub(super) fn prepare_file(
    source: &Source<'_, '_>,
    target: &str,
    file: &str,
) -> Result<Prepared, String> {
    let run = eligible(source, target)?;
    let RunKind::PerFile(settings) = &run.kind else {
        return Err("the selected test does not use a per-file command".into());
    };
    let argv = per_file::argv(&source.work.loaded.root, file, settings)?;
    let adapter = if settings.junit {
        "per-file JUnit command v1"
    } else {
        "per-file command v1"
    };
    let recipe = identity(
        target,
        run,
        adapter,
        settings.threads.map(|width| width.get()),
        Some(file),
    )?;
    command(
        source,
        run,
        &argv,
        settings.junit,
        target,
        per_file::scratch_key(target, file),
        recipe,
    )
}

fn command(
    source: &Source<'_, '_>,
    run: &Run,
    argv: &[String],
    junit: bool,
    target: &str,
    scratch_key: String,
    mut recipe: Recipe,
) -> Result<Prepared, String> {
    let loaded = source.work.loaded;
    let path_independent = loaded.target_path_independent(target);
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    if forbidden(cwd) {
        return Err("the test command uses a private working directory".into());
    }
    let mut environment = environment::effective(&source.ambient, &run.env, junit);
    let temp =
        StableTemp::path_for(source.home.root(), &loaded.root, &scratch_key).map_err(error)?;
    environment.remove(OsStr::new("FG_TEMP_CONTROL"));
    environment.insert("TMPDIR".into(), temp.as_os_str().to_owned());
    let roots = roots(loaded, &environment)?;
    let launcher = launch::Launch::new(&run.wrap, argv, cwd, &environment)?;
    recipe
        .set(
            "working-directory",
            Value::Bytes(normalized(cwd.as_os_str(), &loaded.root)),
        )
        .map_err(error)?;
    recipe
        .set("wrapper", argv_binding(&run.wrap, &loaded.root))
        .map_err(error)?;
    recipe
        .set("command", argv_binding(argv, &loaded.root))
        .map_err(error)?;
    recipe
        .set(
            "environment",
            environment::binding(&environment, &loaded.root, path_independent),
        )
        .map_err(error)?;
    recipe
        .set(
            "launch-choice",
            Value::Bytes(normalized(launcher.program.as_os_str(), &loaded.root)),
        )
        .map_err(error)?;
    let launch_facts = ambient_facts(&mut recipe)?;
    Ok(Prepared {
        recipe,
        roots,
        temp,
        scratch_key,
        path_independent,
        launches: launcher.enrol,
        launch_facts,
        program: launcher.program,
        cwd: cwd.to_owned(),
    })
}

pub(super) fn stable_facts(
    path_independent: bool,
    directory: Option<(u64, u64)>,
) -> Result<Facts, String> {
    let mut facts = Facts::new();
    let mut identity = Vec::with_capacity(22);
    let name = if path_independent {
        "verified-empty-scratch"
    } else {
        let (device, inode) = directory.ok_or("the stable TMPDIR does not exist")?;
        identity.extend_from_slice(&device.to_le_bytes());
        identity.extend_from_slice(&inode.to_le_bytes());
        "stable-tmpdir-directory"
    };
    identity.extend_from_slice(&rustix::process::geteuid().as_raw().to_le_bytes());
    identity.extend_from_slice(&0o700u16.to_le_bytes());
    facts.insert(name, &identity).map_err(error)?;
    Ok(facts)
}

fn eligible<'a>(source: &'a Source<'_, '_>, target: &str) -> Result<&'a Run, String> {
    let work = source.work;
    if !work.result_reuse || work.filter.is_some() || work.prepare_audit {
        return Err("result reuse is off for this run".into());
    }
    eligible_settings(work.loaded, target, work.trace_undeclared)
}

pub(super) fn eligible_settings<'a>(
    loaded: &'a fastgate_config::Loaded,
    target: &str,
    trace: bool,
) -> Result<&'a Run, String> {
    if let Some(why) = loaded.fresh_test_reason(target) {
        return Err(why.into());
    }
    let run = loaded
        .config
        .runs
        .get(target)
        .ok_or("the selected test has no run settings")?;
    if !run.needs.is_empty() || run.prepare_output.is_some() || !run.reader_build_cache.is_empty() {
        return Err(
            "the target needs separately produced artifacts that this recording cannot prove"
                .into(),
        );
    }
    if !matches!(run.kind, RunKind::PerFile(_))
        && !trace
        && !ordinary_cache::declared(loaded, target)
    {
        return Err("the target has not opted into a recorded passing result".into());
    }
    if run.env.contains_key("TMPDIR") || run.env.contains_key("FG_TEMP_CONTROL") {
        return Err("a user-chosen TMPDIR cannot supply verified private scratch".into());
    }
    if loaded.config.result_cache_clock_ttl.is_some() {
        return Err("the target's clock TTL needs a monotonic passing-result proof".into());
    }
    Ok(run)
}

fn identity(
    target: &str,
    run: &Run,
    adapter: &str,
    threads: Option<u32>,
    file: Option<&str>,
) -> Result<Recipe, String> {
    let mut recipe = Recipe::new();
    for (field, value) in [
        ("rung", bytes("test")),
        ("target", bytes(target)),
        ("adapter", bytes(adapter)),
        ("policy", bytes("closed target recorder")),
        (
            "grant-class",
            bytes("empty stdin pipe, stdout and stderr pipes, private scratch"),
        ),
        ("timeout", duration(Some(run.timeout))),
        ("case-budget", duration(run.budget)),
        (
            "configured-threads",
            threads.map_or(Value::Unset, |width| bytes(width.to_le_bytes())),
        ),
    ] {
        recipe.set(field, value).map_err(error)?;
    }
    if let Some(file) = file {
        recipe.set("file", bytes(file)).map_err(error)?;
    }
    Ok(recipe)
}

fn roots(loaded: &Loaded, environment: &environment::Variables) -> Result<Roots, String> {
    let checkout = &loaded.root;
    let roots = Roots::new(checkout).map_err(error)?;
    if let Some(home) = environment.get(OsStr::new("HOME")).map(Path::new)
        && home != checkout
        && home != Path::new("/")
    {
        if forbidden(home) {
            return Err("the test command uses a private home directory".into());
        }
        return roots.with_home(home).map_err(error);
    }
    Ok(roots)
}

fn ambient_facts(recipe: &mut Recipe) -> Result<[u8; 32], String> {
    let kernel = rustix::system::uname();
    let machine = [
        kernel.sysname(),
        kernel.release(),
        kernel.version(),
        kernel.machine(),
        kernel.nodename(),
        kernel.domainname(),
    ];
    recipe
        .set(
            "machine-facts",
            Value::List(machine.map(|field| field.to_bytes().to_vec()).into()),
        )
        .map_err(error)?;
    // Job dispatch installs these handlers before looking up or starting the worker.
    let caught = fastgate_queue::launch::Interrupt::caught_signal_mask();
    let launch = fastgate_process::process::capture::expected_streaming_launch_digest(caught)
        .map_err(|why| format!("the test launch facts could not be measured: {why}"))?;
    recipe.set("launch-facts", bytes(launch)).map_err(error)?;
    Ok(launch)
}

fn duration(value: Option<Duration>) -> Value {
    value.map_or(Value::Unset, |duration| {
        bytes(duration.as_nanos().to_le_bytes())
    })
}

fn argv_binding(words: &[String], root: &Path) -> Value {
    Value::List(
        words
            .iter()
            .map(|word| normalized(OsStr::new(word), root))
            .collect(),
    )
}

fn bytes(value: impl AsRef<[u8]>) -> Value {
    Value::Bytes(value.as_ref().to_vec())
}

fn error(why: impl std::fmt::Display) -> String {
    why.to_string()
}

fn normalized(value: &OsStr, root: &Path) -> Vec<u8> {
    let value = value.as_bytes();
    let prefix = if value.starts_with(b"-") {
        value
            .iter()
            .position(|&byte| byte == b'=')
            .map_or(0, |at| at + 1)
    } else {
        0
    };
    if let Some(rest) = value[prefix..].strip_prefix(root.as_os_str().as_bytes())
        && (rest.is_empty() || rest.starts_with(b"/"))
    {
        // The frame separates a checkout token from a literal that spells one.
        let mut out = vec![1];
        out.extend((prefix as u64).to_le_bytes());
        out.extend(&value[..prefix]);
        out.extend(rest);
        return out;
    }
    let mut out = vec![0];
    out.extend(value);
    out
}
