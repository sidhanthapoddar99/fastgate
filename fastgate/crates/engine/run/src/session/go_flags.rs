//! Go fills an absent or empty GOFLAGS from its own settings. Resolve that
//! value before the first guarded launch and pin it for the invocation.

use crate::language::{Languages, ToolQuery};
use crate::verdict_cache::{NO_ANSWER, ask_managers_within, ask_tool};
use fastgate_base::{env::lookup, executable::which, sync::lock};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::{Config, JobId, Run, RunKind, Step};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Env = BTreeMap<String, String>;
/// `None` where a version manager's stand-in is all there is of Go.
type Answers = BTreeMap<String, Result<Option<String>, String>>;

/// How long Go, and then a version manager, may take to answer. Other commands of the run wait
/// meanwhile, because they may need the same answer.
const LIMIT: Duration = Duration::from_secs(5);

/// The variables besides Go's own `GO…` ones that find Go and its settings file.
const SETTINGS: [&str; 5] = ["PATH", "HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"];

/// Whether `go env GOFLAGS` can read the variable `name`: one of Go's own, or one of [`SETTINGS`].
/// Only these must be text to ask it.
fn go_reads(name: &str) -> bool {
    name.starts_with("GO") || SETTINGS.contains(&name)
}

#[derive(Clone, Copy)]
pub(super) struct Command<'a> {
    cwd: &'a Path,
    program: &'a str,
}

impl<'a> Command<'a> {
    pub(super) fn target(root: &'a Path, run: &'a Run) -> Option<Self> {
        let argv = match &run.kind {
            RunKind::Command { argv, .. } => argv,
            RunKind::PerFile(command) => &command.argv,
            _ => return None,
        };
        Some(Self {
            cwd: run.cwd.as_deref().unwrap_or(root),
            program: argv.first()?,
        })
    }

    pub(super) fn step(root: &'a Path, step: &'a Step) -> Self {
        Self {
            cwd: root,
            program: step.argv.first().map_or("", String::as_str),
        }
    }

    /// A direct invocation can name a Go installation outside PATH.
    fn go(self, env: &Env) -> Option<std::path::PathBuf> {
        let path = Path::new(self.program);
        let direct = is_go(self.program);
        if direct && path.is_absolute() {
            return Some(path.to_owned());
        }
        let program = if direct { self.program } else { "go" };
        which(self.cwd, lookup(env, "PATH")?.as_ref(), program)
    }
}

pub(crate) fn is_go(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name == "go"
                || (fastgate_base::env::NAMES_FOLD_CASE
                    && (name.eq_ignore_ascii_case("go") || name.eq_ignore_ascii_case("go.exe")))
        })
}

/// The defaults for one invocation. Each worker takes the same answers over
/// the private report handle, since flags must never appear in worker arguments.
#[derive(Clone, Default)]
pub struct GoFlags {
    answers: Arc<Mutex<Answers>>,
    skipped: Arc<AtomicBool>,
}

impl GoFlags {
    pub fn take_warning(&self) -> Option<Diagnostic> {
        self.skipped.swap(false, Ordering::Relaxed).then(|| Diagnostic::warning(
            &code::CANNOT_START,
            "Could not read `go env GOFLAGS`. A command ran without changing GOFLAGS. If it starts Go, configure a working Go toolchain.",
        ))
    }

    pub fn answers(&self) -> Vec<u8> {
        let answers = lock(&self.answers);
        if answers.is_empty() {
            return Vec::new();
        }
        serde_json::to_vec(&*answers).unwrap_or_default()
    }

    pub fn receive(&self, bytes: &[u8]) {
        if let Ok(answers) = serde_json::from_slice::<Answers>(bytes) {
            lock(&self.answers).extend(answers);
        }
    }

    fn effective(&self, command: Command<'_>, env: &Env) -> Result<Option<String>, String> {
        if let Some(flags) = lookup(env, "GOFLAGS").filter(|flags| !flags.is_empty()) {
            return Ok(Some(flags.to_owned()));
        }
        if lookup(env, "GOENV") == Some("off") {
            return Ok(Some(String::new()));
        }
        let Some(go) = command.go(env) else {
            // Other commands do not require Go to be installed.
            return Ok(None);
        };
        let go = go.to_str().ok_or("Go's path is not valid UTF-8")?;
        let key = context(command.cwd, go, env);
        let mut answers = lock(&self.answers);
        let flags = answers
            .entry(key)
            .or_insert_with(|| configured(command.cwd, go, env, LIMIT))
            .clone()?;
        if flags.is_none() && is_go(command.program) {
            return Err(format!(
                "the version manager behind `{go}` starts no Go in `{}`. Choose a Go version there",
                command.cwd.display()
            ));
        }
        Ok(flags)
    }

    /// Prefix the count so a requested repetition count still wins.
    pub(super) fn guard(
        &self,
        command: Command<'_>,
        env: &mut Env,
        isolated: bool,
    ) -> fastgate_diag::Result<()> {
        let failed = |why: String| Diagnostic::error(&code::CANNOT_START, why).boxed();
        // Go is asked with the variables it can read; one it cannot read may be anything. A Go
        // command still stops when one it reads is not text, and another command goes on as when
        // Go cannot answer.
        let answer = if isolated || lookup(env, "GOFLAGS").is_some_and(|flags| !flags.is_empty()) {
            self.effective(command, env)
        } else {
            let configured = (env.clone(), &*env);
            super::environment::kept_for(command.cwd, configured, &[], Some(&go_reads))
                .and_then(|inherited| self.effective(command, &inherited))
        };
        let mut flags = match answer {
            Ok(Some(flags)) => flags,
            Ok(None) => return Ok(()),
            Err(why) if is_go(command.program) => return Err(failed(why)),
            // That the text of a script names Go proves no launch, so the command starts.
            Err(_) => {
                self.skipped.store(true, Ordering::Relaxed);
                return Ok(());
            }
        };
        if fastgate_base::env::NAMES_FOLD_CASE {
            env.retain(|name, _| !name.eq_ignore_ascii_case("GOFLAGS"));
        }
        let prefix = if flags.is_empty() {
            "-count=1"
        } else {
            "-count=1 "
        };
        flags.insert_str(0, prefix);
        env.insert("GOFLAGS".into(), flags);
        Ok(())
    }
}

/// What `go` says of its GOFLAGS in `cwd`, with `limit` for each question. A version manager is asked
/// only about a `go` that ran to its end and gave no answer: one that stalled is not asked again.
fn configured(cwd: &Path, go: &str, env: &Env, limit: Duration) -> Result<Option<String>, String> {
    let query = ToolQuery::new(go, ["env", "GOFLAGS"], cwd);
    let answer = match ask_tool(&query, env, limit) {
        Err(why) if why.ends_with(NO_ANSWER) && starts_nothing(cwd, go, env, limit) => {
            return Ok(None);
        }
        asked => asked?,
    };
    if answer.len() > 32 * 1024 || answer.contains('\0') {
        return Err("`go env GOFLAGS` gave an unusable environment value".into());
    }
    Ok(Some(answer.trim_end_matches(['\r', '\n']).to_owned()))
}

/// Whether `go` is the stand-in of a version manager that has no Go for `cwd`.
fn starts_nothing(cwd: &Path, go: &str, env: &Env, limit: Duration) -> bool {
    let search = lookup(env, "PATH").unwrap_or_default();
    let ask = ask_managers_within(cwd, env, limit);
    let program = fastgate_cache::declared::program;
    matches!(program(cwd, search.as_ref(), go, &ask), Ok(None))
}

/// Tool selection and the location of Go's user settings can differ for each command.
/// Ignore the run's own scratch directories and lease.
fn context(cwd: &Path, go: &str, env: &Env) -> String {
    let mut hash = Sha256::new();
    hash.update(cwd.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(go.as_bytes());
    let chooses = |name: &&str| fastgate_cache::declared::manager_reads(name);
    let names: BTreeSet<_> = SETTINGS
        .into_iter()
        .chain(["GOENV", "GOROOT", "GOTOOLCHAIN", "GOWORK"])
        .chain(env.keys().map(String::as_str).filter(chooses))
        .collect();
    for name in names {
        hash.update([0]);
        if let Some(value) = lookup(env, name) {
            hash.update(name.as_bytes());
            hash.update([0]);
            hash.update(value.as_bytes());
        }
    }
    fastgate_base::hex::encode(hash.finalize())
}

fn original(
    languages: &Languages<'_>,
    root: &Path,
    config: &Config,
    own: &Env,
) -> Result<Env, String> {
    if config.strict_env {
        super::environment::strict(config, languages, root, own, own.clone()).map_err(|d| d.cause)
    } else {
        let configured = (own.clone(), own);
        super::environment::kept_for(root, configured, &config.pass_env, Some(&go_reads))
    }
}

impl Languages<'_> {
    /// Independent workers may use the same Go installation. Resolve it before
    /// dispatch. A worker reports a failed lookup only if it reaches that launch.
    pub fn prepare_command_flags(&self, root: &Path, config: &Config, id: &JobId) {
        let run = &config.runs[id.run_name()];
        let probe = |command: Command<'_>, own: &Env| {
            if let Ok(env) = original(self, root, config, own) {
                let _ = self.go_flags.effective(command, &env);
            }
        };
        // A folder a step has yet to make cannot answer; the look asks from the folder it chose.
        let target =
            Command::target(root, run).filter(|c| !matches!(c.cwd.try_exists(), Ok(false)));
        if let Some(command) = target {
            probe(command, &run.env);
        }
        let above = match id {
            JobId::Part { parent, .. } => config.runs[parent].needs.as_slice(),
            JobId::Target(_) => &[],
        };
        for name in above.iter().chain(&run.needs) {
            let step = &config.steps[name];
            probe(Command::step(root, step), &step.env);
        }
    }
}

/// Only image-backed launches can both require fresh inner results and store
/// a pass. Include each command's effective flags in that pass. The target's own
/// flags are asked in `asked`, the folder its look chose; each step's at the root.
pub(crate) fn image_inputs<'a>(
    languages: &Languages<'_>,
    (root, asked): (&Path, &Path),
    config: &Config,
    target: &str,
    launched: &Env,
    steps: &[(&str, &Step)],
    elsewhere: &dyn Fn(&str) -> Option<&'a Env>,
) -> Result<Vec<(String, String)>, String> {
    let mut facts = Vec::new();
    let mut count = |name, command: Command<'_>, env: &Env| -> Result<(), String> {
        if let Some(flags) = languages.go_flags.effective(command, env)? {
            facts.push((name, fastgate_base::hex::encode(Sha256::digest(flags))));
        }
        Ok(())
    };
    let run = &config.runs[target];
    if let Some(command) = Command::target(root, run) {
        let command = Command {
            cwd: asked,
            ..command
        };
        count("command GOFLAGS".into(), command, launched)?;
    }
    for (name, step) in steps {
        let env = match elsewhere(name) {
            Some(env) => Cow::Borrowed(env),
            None => Cow::Owned(original(languages, root, config, &step.env)?),
        };
        count(
            format!("step {name} GOFLAGS"),
            Command::step(root, step),
            &env,
        )?;
    }
    Ok(facts)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// `go` is mise's stand-in, and mise does `says`. What `go` said of its GOFLAGS, and the
    /// questions that mise got.
    fn asked(says: &str) -> (Result<Option<String>, String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let (mise, go) = (dir.path().join("mise"), dir.path().join("go"));
        let script = format!("#!/bin/sh\necho \"$1\" >> \"${{0%/*}}/asked\"\n{says}\n");
        std::fs::write(&mise, script).unwrap();
        std::fs::set_permissions(&mise, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&mise, &go).unwrap();
        let search = format!("{}:/usr/bin:/bin", dir.path().display());
        let env = Env::from([("PATH".to_owned(), search)]);
        // Long enough for a shell to start on a busy machine.
        let limit = Duration::from_secs(2);
        let flags = configured(dir.path(), go.to_str().unwrap(), &env, limit);
        let questions = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        (flags, questions)
    }

    #[test]
    fn a_go_that_stalls_is_not_asked_about_again() {
        let (flags, questions) = asked("exec sleep 20");
        let why = flags.unwrap_err();
        assert!(why.ends_with("did not finish in time"), "{why}");
        assert_eq!(questions, "env\n", "the manager was asked too");
    }

    #[test]
    fn a_manager_that_stalls_after_go_gave_no_answer_ends_at_the_same_limit() {
        let began = std::time::Instant::now();
        let (flags, questions) = asked("test \"$1\" = which || exit 1\nexec sleep 20");
        let why = flags.unwrap_err();
        assert!(why.ends_with(NO_ANSWER), "the first reason stays: {why}");
        assert_eq!(questions, "env\nwhich\n");
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_manager_without_a_go_leaves_the_flags_unset() {
        assert_eq!(asked("exit 1"), (Ok(None), "env\nwhich\n".to_owned()));
    }
}
