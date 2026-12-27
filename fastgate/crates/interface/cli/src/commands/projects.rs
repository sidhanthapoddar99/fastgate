//! `fastgate projects`: every project that fastgate keeps something of on this machine, and
//! `fastgate projects remove`, which shows what would go and removes it with `--apply`.

pub(super) mod storage;
mod text;

use super::analyze::period;
use super::cache::by_days::{Next, Preview};
use super::load_args::HOME_VAR;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use fastgate_analytics::{Reader, timings};
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_projects::{Choice, Filter, Kept, Project, Removal, Removed, Stopped};
use fastgate_store::{Home, Located, ProjectId};
use serde::Serialize;

pub(crate) const SPEC: Spec = Spec {
    name: "projects",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[
        Doc {
            path: "projects",
            examples: &[
                Example {
                    run: "fastgate projects",
                    does: "Each project that fastgate keeps something of: its runs, its last run, what it takes on the disk, what of it goes next and where it lies",
                },
                Example {
                    run: "fastgate projects --json",
                    does: "The same as JSON, with every size in bytes",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate projects")],
            related: &["cache status", "home status"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/projects.json"
            )),
            ..Doc::EMPTY
        },
        Doc {
            path: "projects remove",
            examples: &[
                Example {
                    run: "fastgate projects remove --temporary",
                    does: "Show the projects that lie in temporary folders, and what each one takes. Nothing goes without --apply",
                },
                Example {
                    run: "fastgate projects remove --gone --unused 30d",
                    does: "Show those whose folders are gone and that nothing used for 30 days",
                },
                Example {
                    run: "fastgate projects remove --temporary --apply",
                    does: "Remove them. This can not be undone",
                },
            ],
            failing: &[Example {
                run: "fastgate projects remove shop",
                does: "Exit 2: fastgate keeps nothing of a project with that name",
            }],
            related: &["projects", "cache prune"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/projects-remove.json"
            )),
            ..Doc::EMPTY
        },
    ],
    env: &[HOME_VAR],
};

const fn no_home(run: &'static str) -> Example {
    Example {
        run,
        does: "Exit 2: FASTGATE_HOME is set but empty",
    }
}

const PROJECT: &str = "project";
const TEMPORARY: &str = "temporary";
const GONE: &str = "gone";
const UNUSED: &str = "unused";

fn command() -> Command {
    let flag = |name, help| {
        Arg::new(name)
            .long(name)
            .action(ArgAction::SetTrue)
            .help(help)
    };
    Command::new("projects")
        .about("Show the projects fastgate keeps something of, and remove one")
        .long_about(
            "Show every project that fastgate keeps something of on this machine, the one that ran \
             last first: its kept runs, its last run, what its logs, passes, builds and run graph \
             take in fastgate's home, what the next clean-up removes of that by itself, and the \
             checkout of its last run. A project is marked active while a \
             run or a kept service of it is alive, temporary when every checkout lies in a folder \
             for temporary files, and gone when no folder of it is there any more.",
        )
        .args_conflicts_with_subcommands(true)
        .subcommand(
            Command::new("remove")
                .about("Preview or remove what fastgate keeps of projects")
                .long_about(
                    "Remove everything that fastgate keeps of a project: its runs, times, failures \
                     and suggestions, its logs, passes, builds and run graph. Without --apply it only shows \
                     what would go. The project's own folder is never touched, and a project that \
                     runs again starts as a new one. A removal can not be undone. An active \
                     project is refused by name, and stays with a filter. Several filters choose \
                     the projects that fit all of them.",
                )
                .after_help(
                    "A temporary project goes by itself seven days after its last run. Of any \
                     other one the runs, passes, logs and builds go by the days below `retention` \
                     in `~/.fastgate/fastgate.yaml`. The sums of a day by who started the runs \
                     name no project, so a removed one keeps its share there. A service that is \
                     still up stays until `fastgate resources gc`.",
                )
                .arg(
                    Arg::new(PROJECT)
                        .value_name("PROJECT")
                        .num_args(1..)
                        .conflicts_with_all([TEMPORARY, GONE, UNUSED])
                        .help("A project's ID, or its name when only one project has it"),
                )
                .arg(flag(
                    TEMPORARY,
                    "Those with every checkout in a folder for temporary files",
                ))
                .arg(flag(GONE, "Those of which no folder is there any more"))
                .arg(
                    Arg::new(UNUSED)
                        .long(UNUSED)
                        .value_name("TIME")
                        .help("Those that nothing used for so long, such as 30d or 2w"),
                )
                .arg(flag(
                    "apply",
                    "Remove them [default: only show what would go]",
                ))
                .group(
                    ArgGroup::new("which")
                        .args([PROJECT, TEMPORARY, GONE, UNUSED])
                        .multiple(true)
                        .required(true),
                ),
        )
}

fn run(_: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let home = Home::existing(&fastgate_store::locate()?)?;
    let all = home.as_ref().map(fastgate_projects::read).transpose()?;
    match (m.subcommand(), &home) {
        (Some((_, m)), home) => remove(home.as_ref(), all.unwrap_or_default(), m),
        (None, home) => {
            let mut preview = home.as_ref().and_then(Preview::of);
            let all = measured(home.as_ref(), all.unwrap_or_default(), preview.as_mut());
            Ok(Outcome::new()
                .text(text::list(&all))
                .field("total_bytes", total(all.iter().map(|one| &one.project)))
                .field("projects", &all))
        }
    }
}

fn measured(
    home: Option<&Home>,
    projects: Vec<Project>,
    mut preview: Option<&mut Preview<'_>>,
) -> Vec<Listed> {
    projects
        .into_iter()
        .map(|mut project| {
            if let Some(home) = home {
                project.measure(home);
            }
            Listed {
                next_cleanup: preview.as_mut().map(|it| it.next(&project)),
                project,
            }
        })
        .collect()
}

fn remove(home: Option<&Home>, all: Vec<Project>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let done = Done::of(home, all, &choice(m)?, m.get_flag("apply"))?;
    Ok(done.outcome())
}

/// The projects of a home for the live view. `measured`: with what each takes.
pub(crate) fn listed(located: &Located, measured: bool) -> Result<Vec<Project>, Failure> {
    let Some(home) = Home::existing(located)? else {
        return Ok(Vec::new());
    };
    let mut all = fastgate_projects::read(&home)?;
    if measured {
        all.iter_mut().for_each(|project| project.measure(&home));
    }
    Ok(all)
}

/// The preview of a removal in the live view, or with `apply` the removal itself.
pub(crate) fn remove_chosen(
    located: &Located,
    choice: &Choice,
    apply: bool,
) -> Result<Done, Failure> {
    let home = Home::existing(located)?;
    let all = home.as_ref().map(fastgate_projects::read).transpose()?;
    Done::of(home.as_ref(), all.unwrap_or_default(), choice, apply)
}

fn choice(m: &ArgMatches) -> Result<Choice, Failure> {
    if let Some(names) = m.get_many::<String>(PROJECT) {
        return Ok(Choice::Named(names.cloned().collect()));
    }
    let unused = m.get_one::<String>(UNUSED).map(|text| moment(text));
    Ok(Choice::Filter(Filter {
        temporary: m.get_flag(TEMPORARY),
        gone: m.get_flag(GONE),
        unused_since_ms: unused.transpose()?,
    }))
}

/// The moment that was so long ago, such as `30d`.
fn moment(text: &str) -> fastgate_diag::Result<i64> {
    let now = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
    let ago = period::length(text).map(|ms| now.saturating_sub(ms));
    ago.ok_or_else(|| {
        let why = format!("`{text}` is no length of time: give a number and a unit, such as 30d");
        Diagnostic::error(&code::USAGE, why).boxed()
    })
}

/// What all of them take, `None` when a part could not be measured.
fn total<'a>(all: impl IntoIterator<Item = &'a Project>) -> Option<u64> {
    let mut bytes = all.into_iter().map(|one| one.bytes.as_ref()?.total());
    bytes.try_fold(0u64, |sum, bytes| Some(sum.saturating_add(bytes?)))
}

/// A project of the list.
#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    project: Project,
    /// What goes of it by itself, `None` when the global settings cannot be read.
    next_cleanup: Option<Next>,
}

/// A project of the preview or of the removal.
#[derive(Debug, Serialize)]
pub(crate) struct Row {
    #[serde(flatten)]
    pub(crate) project: Project,
    /// How many rows of the store are its own.
    pub(crate) rows: u64,
    pub(crate) removed: bool,
}

impl Row {
    fn of(home: &Home, history: Option<&Reader>, mut project: Project) -> Result<Self, Failure> {
        project.measure(home);
        let rows = history.map(|it| fastgate_analytics::projects::rows(it, &project.project));
        let rows = rows.transpose()?.unwrap_or_default();
        Ok(Self {
            rows: rows.into_values().sum(),
            project,
            removed: false,
        })
    }
}

/// What the command showed or did.
#[derive(Debug, Default)]
pub(crate) struct Done {
    applied: bool,
    pub(crate) remove: Vec<Row>,
    pub(crate) stay: Vec<Kept>,
    /// Earlier removals that were stopped, and are finished now.
    finished: Vec<String>,
    pub(crate) faults: Vec<Diagnostic>,
}

impl Done {
    /// What goes and what stays of `all`, and with `apply` the removal itself.
    fn of(
        home: Option<&Home>,
        all: Vec<Project>,
        choice: &Choice,
        apply: bool,
    ) -> Result<Self, Failure> {
        let chosen = choice.of(all)?;
        let mut done = Self {
            applied: apply,
            stay: chosen.stay,
            ..Self::default()
        };
        if let Some(home) = home {
            let history = timings::open_reader(home)?;
            for project in chosen.go {
                done.remove.push(Row::of(home, history.as_ref(), project)?);
            }
            drop(history);
            if apply {
                done.apply(home)?;
            }
        }
        Ok(done)
    }

    /// Removes each project of the preview. One that fails or began to run stays, and the others
    /// still go.
    fn apply(&mut self, home: &Home) -> Result<(), Failure> {
        let removal = Removal::start(home)?;
        let Stopped {
            finished, failed, ..
        } = removal.finish_stopped(None).unwrap_or_else(|e| {
            self.faults.push(*e);
            Stopped::default()
        });
        self.finished = finished;
        let is_left = |row: &&mut Row| failed.iter().all(|(it, _)| *it != row.project.project);
        for row in self.remove.iter_mut().filter(is_left) {
            let project = row.project.project.clone();
            match ProjectId::explicit(&project).and_then(|id| removal.remove(&id, None)) {
                Ok(Removed::Whole | Removed::Begun) => row.removed = true,
                Ok(Removed::Not(why)) => self.stay.push(Kept { project, why }),
                Err(fault) => self.faults.push(*fault),
            }
        }
        self.faults
            .extend(failed.into_iter().map(|(_, fault)| fault));
        Ok(())
    }

    fn outcome(self) -> Outcome {
        Outcome::new()
            .text(text::removal(&self))
            .field("applied", self.applied)
            .field("projects", &self.remove)
            .field(
                "total_bytes",
                total(self.remove.iter().map(|row| &row.project)),
            )
            .field("kept", &self.stay)
            .field("finished", &self.finished)
            .diagnostics(self.faults)
    }
}
