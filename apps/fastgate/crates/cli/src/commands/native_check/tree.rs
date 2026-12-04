//! Native question-tree recipes and positive coverage from a retired check.

mod coverage;
mod environment;
pub(super) mod lookup;
mod rustfmt;

pub(super) use coverage::coverage;

use fastgate_config::Loaded;
use fastgate_lint::{Ctx, Job, Log, Scope, Tool, UnitRecord, run::recipe_commands};
use fastgate_passes::{Checkout, Store, TargetReset};
use fastgate_select::Rung;
use fastgate_tree::{Digest, Facts, Recipe, Value};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) struct Prepared {
    pub weak: Digest,
    resets: ResetStamps,
    pub launch: Vec<PathBuf>,
    pub operands: Vec<String>,
    launch_facts: [u8; 32],
    local_cargo: bool,
    pub(super) portable_cargo: bool,
}

impl Prepared {
    pub(super) fn facts(&self, checkout: &Checkout) -> fastgate_tree::Result<Facts> {
        let mut facts = Facts::new();
        if self.local_cargo {
            facts.insert("native.clippy-build-owner", &checkout.identity())?;
        }
        Ok(facts)
    }

    /// PATH selection can precede the trace. Every retired child must have started with the
    /// program the recipe chose, including a Rustfmt unit's optional Cargo metadata child.
    pub(super) fn verify_launches(&self, record: &UnitRecord) -> Result<(), String> {
        let first = self.launch.get(..1).ok_or("the recipe has no launcher")?;
        for (part, expected) in [(&record.probe, first), (&record.check, &self.launch)] {
            self.verify_part(part, expected)?;
        }
        Ok(())
    }

    fn verify_part(
        &self,
        part: &fastgate_lint::Record,
        expected: &[PathBuf],
    ) -> Result<(), String> {
        let Log::Recorded(log) = &part.log else {
            return Err("a child did not supply a recorded launch".into());
        };
        if part.initial_execs.is_empty()
            || part.initial_execs.len() != part.cost.children
            || part
                .initial_execs
                .iter()
                .any(|path| !expected.contains(path))
        {
            return Err("a traced child did not prove the recipe's launcher selection".into());
        }
        if !log.recorded_launches().is_some_and(|samples| {
            samples.len() == part.cost.children
                && samples.iter().all(|sample| *sample == self.launch_facts)
        }) {
            return Err("a traced child did not match the recipe's launch facts".into());
        }
        Ok(())
    }
}

/// Reconstructs the recipe inside the verified worker's grant, before creating any capture.
pub(super) fn weak(
    store: &Store,
    loaded: &Loaded,
    job: &Job<'_>,
    ctx: Ctx<'_>,
) -> Result<Prepared, String> {
    weak_with(store, loaded, job, ctx, &std::env::vars_os().collect())
}

fn weak_with(
    store: &Store,
    loaded: &Loaded,
    job: &Job<'_>,
    ctx: Ctx<'_>,
    inherited: &environment::Variables,
) -> Result<Prepared, String> {
    let subjects = Subjects::of(loaded, job)?;
    let commands = recipe_commands(job.unit, ctx, job.scope)?;
    let mut recipe = identity(&subjects, job)?;
    let root = ctx.root;
    for (role, command) in [("probe", &commands.probe), ("check", &commands.check)] {
        command_fields(&mut recipe, role, command, ctx, inherited, job.unit.tool)?;
    }
    recipe
        .set("operands", list(&commands.operands))
        .map_err(error)?;
    if job.unit.tool == Tool::Rustfmt {
        recipe
            .set(
                "rustfmt-editions",
                rustfmt::binding(&commands.rustfmt, root),
            )
            .map_err(error)?;
    }
    recipe
        .set(
            "launch-choice",
            Value::List(
                commands
                    .launches
                    .iter()
                    .map(|path| normalized(path.as_os_str(), root))
                    .collect(),
            ),
        )
        .map_err(error)?;
    let launch_facts = fastgate_process::process::capture::expected_recorded_launch_digest(0)
        .map_err(|why| format!("the native launch facts could not be measured: {why}"))?;
    ambient_facts(&mut recipe, launch_facts)?;
    let resets = ResetStamps::capture(store, subjects.targets)?;
    let weak = resets.derive(&mut recipe)?;
    Ok(Prepared {
        weak,
        resets,
        launch: commands.launches,
        operands: commands.operands,
        launch_facts,
        local_cargo: job.unit.tool == Tool::Clippy && !subjects.portable_cargo,
        portable_cargo: subjects.portable_cargo,
    })
}

fn identity(subjects: &Subjects<'_>, job: &Job<'_>) -> Result<Recipe, String> {
    let unit = job.unit;
    let mut recipe = Recipe::new();
    let scope = match job.scope {
        Scope::Full => Value::Unset,
        Scope::Changed(paths) => list(paths),
    };
    let name = if unit.tool == Tool::Clippy {
        "clippy invocation"
    } else {
        &unit.name
    };
    for (field, value) in [
        ("runner", bytes(unit.tool.name())),
        ("adapter", bytes("native check v1")),
        ("unit", bytes(name)),
        ("rungs", list(subjects.rungs.iter().copied().map(rung))),
        ("mode", bytes("check")),
        ("tool-pin", bytes(&unit.version)),
        ("path-specs", list(&unit.paths)),
        ("scope", scope),
        (
            "timeout",
            Value::Bytes(job.limit.as_nanos().to_le_bytes().to_vec()),
        ),
        ("policy", bytes("native evidence and closed recorder")),
        ("grant-class", bytes("native check, empty stdin pipe")),
    ] {
        recipe.set(field, value).map_err(error)?;
    }
    if subjects.portable_cargo {
        recipe
            .set("artifact-scope", bytes("portable cold build"))
            .map_err(error)?;
    }
    Ok(recipe)
}

fn command_fields(
    recipe: &mut Recipe,
    role: &str,
    command: &Command,
    ctx: Ctx<'_>,
    inherited: &environment::Variables,
    tool: Tool,
) -> Result<(), String> {
    let cwd = command
        .get_current_dir()
        .ok_or("the native launch has no directory")?;
    let argv = std::iter::once(command.get_program()).chain(command.get_args());
    for (field, value) in [
        ("cwd", Value::Bytes(normalized(cwd.as_os_str(), ctx.root))),
        (
            "argv",
            Value::List(argv.map(|arg| normalized(arg, ctx.root)).collect()),
        ),
        (
            "environment",
            environment::binding(
                command,
                inherited,
                ctx,
                tool == Tool::Clippy && role == "check",
            ),
        ),
    ] {
        recipe
            .set(&format!("{role}-{field}"), value)
            .map_err(error)?;
    }
    Ok(())
}

fn ambient_facts(recipe: &mut Recipe, launch_facts: [u8; 32]) -> Result<(), String> {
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
        .set("machine-facts", list(machine.map(|field| field.to_bytes())))
        .map_err(error)?;
    recipe
        .set("launch-facts", bytes(launch_facts))
        .map_err(error)
}

struct Subjects<'a> {
    rungs: BTreeSet<Rung>,
    targets: Vec<&'a str>,
    portable_cargo: bool,
}

impl<'a> Subjects<'a> {
    fn of(loaded: &'a Loaded, job: &'a Job<'_>) -> Result<Self, String> {
        let unit = job.unit;
        let model = loaded.compiled.model();
        let selected = model
            .targets
            .get(&unit.name)
            .ok_or("the native unit has no configured rung")?;
        let mut subjects = Self {
            rungs: BTreeSet::from([selected.rung]),
            targets: vec![&unit.name],
            portable_cargo: false,
        };
        if unit.tool == Tool::Clippy {
            for (name, candidate) in &loaded.config.checks {
                if name != &unit.name
                    && candidate.timeout == job.limit
                    && unit.same_invocation(&candidate.unit)
                    && let Some(target) = model.targets.get(name)
                {
                    subjects.rungs.insert(target.rung);
                    subjects.targets.push(name);
                }
            }
            subjects.targets.sort_unstable();
            subjects.portable_cargo = subjects
                .targets
                .iter()
                .all(|target| loaded.target_path_independent(target));
        }
        Ok(subjects)
    }
}

/// Every target sharing this native invocation can independently rotate its key.
#[derive(Default)]
struct ResetStamps(Vec<(String, TargetReset)>);

impl ResetStamps {
    fn capture<'a>(
        store: &Store,
        targets: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, String> {
        let stamps = targets
            .into_iter()
            .map(|target| {
                store
                    .target_reset(target)
                    .map(|stamp| (target.to_owned(), stamp))
            })
            .collect::<fastgate_diag::Result<_>>()
            .map_err(error)?;
        Ok(Self(stamps))
    }

    fn derive(&self, recipe: &mut Recipe) -> Result<Digest, String> {
        let ((_, primary), aliases) = self
            .0
            .split_first()
            .ok_or("the native recipe has no target")?;
        if !aliases.is_empty() {
            let marker = Recipe::new();
            let resets = aliases
                .iter()
                .map(|(_, stamp)| stamp.weak(&marker))
                .filter(|stamped| *stamped != marker.weak())
                .map(|stamped| stamped.hex());
            recipe.set("alias-resets", list(resets)).map_err(error)?;
        }
        Ok(primary.weak(recipe))
    }

    fn confirm(&self, store: &Store) -> Result<(), String> {
        for (target, expected) in &self.0 {
            if store.target_reset(target).map_err(error)? != *expected {
                return Err(format!(
                    "native target `{target}` reset during pass validation"
                ));
            }
        }
        Ok(())
    }
}

fn rung(id: Rung) -> &'static str {
    match id {
        Rung::Lint => "lint",
        Rung::Format => "format",
        Rung::Typecheck => "typecheck",
        Rung::Test => "test",
    }
}

fn list(items: impl IntoIterator<Item = impl AsRef<[u8]>>) -> Value {
    Value::List(
        items
            .into_iter()
            .map(|item| item.as_ref().to_vec())
            .collect(),
    )
}

fn bytes(value: impl AsRef<[u8]>) -> Value {
    Value::Bytes(value.as_ref().to_vec())
}

fn error(why: impl std::fmt::Display) -> String {
    why.to_string()
}

// Keep the token distinct from literal bytes, even if an argument spells a token itself.
fn normalized(value: &OsStr, root: &Path) -> Vec<u8> {
    let value = value.as_bytes();
    let mut prefix = 0;
    if value.starts_with(b"-")
        && let Some(equal) = value.iter().position(|&byte| byte == b'=')
    {
        prefix = equal + 1;
    }
    let root = root.as_os_str().as_bytes();
    if let Some(rest) = value[prefix..].strip_prefix(root)
        && (rest.is_empty() || rest.starts_with(b"/"))
    {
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

#[cfg(test)]
mod tests;
