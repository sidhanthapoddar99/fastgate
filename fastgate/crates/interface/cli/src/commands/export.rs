//! `fastgate export`: one zip of what fastgate keeps on this machine, for its maintainers to find
//! what went wrong: the kept run logs, the store's records, the settings files and fastgate's own
//! records, with a manifest. Every file goes through the scrubber `fastgate report` uses, and no
//! environment file goes in. It only reads: nothing it exports is changed or removed. The live
//! view's Export page calls [`export`] too.

mod files;
mod place;
mod write;

#[cfg(test)]
mod tests;

pub(crate) use place::Place;

use crate::commands::report::redact::{self, Redaction};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command, value_parser};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What the person reads before sending the zip, because no scrubber knows every secret.
pub(crate) const READ_FIRST: &str = "The run logs hold whatever the tests printed. fastgate took \
                                     out the secrets, paths and names it knows; read the zip \
                                     before you send it.";

pub(crate) const SPEC: Spec = Spec {
    name: "export",
    group: Group::Rare,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "export",
        examples: &[
            Example {
                run: "fastgate export --help",
                does: "Show what the zip holds and what it leaves out",
            },
            Example {
                run: "fastgate export --to . --help",
                does: "The same help; --to writes the zip in another folder than Downloads",
            },
        ],
        failing: &[Example {
            run: "fastgate export --to missing-folder",
            does: "Exit 3: there is no folder missing-folder here, so no zip is written",
        }],
        related: &["report draft --help", "doctor"],
        schema: Some(include_str!("../../../../../schemas/commands/export.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("export")
        .about("Write one zip of fastgate's logs, records and settings, scrubbed, to Downloads")
        .long_about(
            "Write one zip for fastgate's maintainers to find what went wrong: the kept run logs, \
             every record of the store as JSON lines, the home's and this project's settings \
             files, fastgate's own records of the queue and its drafted reports, and \
             manifest.json, which names the version, the system and what each part holds. Every \
             file first goes through the scrubber `fastgate report draft` uses: secrets become \
             [redacted], the checkout's paths become relative, the home becomes ~, other absolute \
             paths become <path>, and the projects', the host's and the account's names become \
             <project>, <host> and <user>. An environment file never goes in. The zip goes in the \
             Downloads folder, else in the home folder with a note, and nothing is sent. Read it \
             before you send it: the run logs hold whatever the tests printed.",
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("FOLDER")
                .value_parser(value_parser!(PathBuf))
                .help("Write the zip in this folder [default: Downloads, else the home folder]"),
        )
}

fn run(_: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let failed = |why: String| Failure::from(Diagnostic::error(&cli_code::EXPORT_FAILED, why));
    let place = match m.get_one::<PathBuf>("to") {
        Some(folder) => Place::given(folder.clone()),
        None => Place::downloads().map_err(failed)?,
    };
    let home = fastgate_store::locate().map_err(|d| failed(d.cause))?.path;
    let source = Source {
        home,
        cwd: std::env::current_dir().ok(),
    };
    let exported = export(&source, &place, &mut |_| {}).map_err(failed)?;
    Ok(Outcome::new()
        .text(summary(&exported))
        .field("path", &exported.path)
        .field("bytes", exported.bytes)
        .field("parts", &exported.parts)
        .field("redactions", &exported.redactions)
        .field("left_out", &exported.left_out)
        .field("note", &exported.note))
}

fn summary(exported: &Exported) -> String {
    let mut text = format!(
        "fastgate export: wrote {} ({})\n",
        exported.path.display(),
        fastgate_base::format::bytes(exported.bytes)
    );
    for sum in &exported.parts {
        text.push_str(&format!("  {:<10} {} files\n", sum.part, sum.files));
    }
    let taken: usize = exported.redactions.iter().map(|r| r.count).sum();
    text.push_str(&format!("  took out {taken} secrets, paths and names\n"));
    if !exported.left_out.is_empty() {
        let n = exported.left_out.len();
        text.push_str(&format!("  left out {n} files; manifest.json says why\n"));
    }
    if let Some(note) = &exported.note {
        text.push_str(&format!("  {note}\n"));
    }
    text.push_str(&format!("  {READ_FIRST}\n"));
    text
}

/// What an export reads: fastgate's home, and the folder the command or the view runs in, whose
/// project's settings go in.
pub(crate) struct Source {
    pub(crate) home: PathBuf,
    pub(crate) cwd: Option<PathBuf>,
}

/// How far an export got: `done` of `of` files, the store counting as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Step {
    pub(crate) part: &'static str,
    pub(crate) done: u64,
    pub(crate) of: u64,
}

/// The zip written, and what went in.
#[derive(Debug, Serialize)]
pub(crate) struct Exported {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) parts: Vec<Sum>,
    pub(crate) redactions: Vec<Redaction>,
    pub(crate) left_out: Vec<LeftOut>,
    pub(crate) note: Option<String>,
}

/// One part's files and their bytes after scrubbing.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Sum {
    pub(crate) part: &'static str,
    pub(crate) files: u64,
    pub(crate) bytes: u64,
}

impl Sum {
    fn of(part: Part) -> Self {
        Self {
            part: part.folder(),
            files: 0,
            bytes: 0,
        }
    }

    fn add(&mut self, bytes: usize) {
        self.files += 1;
        self.bytes += bytes as u64;
    }
}

/// A file that stayed out, by its scrubbed path, and why.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LeftOut {
    pub(crate) path: String,
    pub(crate) why: &'static str,
}

/// The zip's folders, in the order they are written: the small ones first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Settings,
    Analytics,
    Fastgate,
    RunLogs,
}

impl Part {
    const ALL: [Part; 4] = [
        Self::Settings,
        Self::Analytics,
        Self::Fastgate,
        Self::RunLogs,
    ];

    fn folder(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Analytics => "analytics",
            Self::Fastgate => "fastgate",
            Self::RunLogs => "run-logs",
        }
    }

    fn holds(self) -> &'static str {
        match self {
            Self::Settings => {
                "the home's fastgate.toml and tui.toml, and every config file this project reads"
            }
            Self::Analytics => "every row of the store, one JSON object per line, a file per table",
            Self::Fastgate => {
                "fastgate's own records: the queue's admitted runs and measured peaks, drafted \
                 reports and the update check"
            }
            Self::RunLogs => "the kept run logs and the records of past runs, per project",
        }
    }
}

/// Writes the zip in `place`, telling `step` how far it got, and gives back what it wrote.
pub(crate) fn export(
    source: &Source,
    place: &Place,
    step: &mut dyn FnMut(Step),
) -> Result<Exported, String> {
    let project = Project::read(source);
    let found = files::gather(&source.home, &project.config, project.root.as_deref());
    let mut names = project.names;
    names.extend(known_projects(&source.home));
    let mut redactor = redact::of_machine(project.root.as_deref(), names);
    redactor.secrets.extend(project.secrets);
    write::zip((&source.home, found, &redactor), place, step)
}

/// The project the export runs in: where it is, its names, the secrets its config holds and
/// every config file it reads. Outside a project, the home's file alone.
#[derive(Default)]
struct Project {
    root: Option<PathBuf>,
    names: Vec<String>,
    secrets: Vec<String>,
    config: Vec<PathBuf>,
}

impl Project {
    fn read(source: &Source) -> Self {
        let Some(cwd) = source.cwd.clone() else {
            return Self::default();
        };
        let options = fastgate_workspace::config::LoadOptions::from_process(
            cwd,
            None,
            Some(source.home.clone()),
            Vec::new(),
            &[],
        );
        let Ok((options, _)) = options else {
            return Self::default();
        };
        let config = config_files(&options);
        let Ok(loaded) = fastgate_workspace::config::load(&options) else {
            // A config that does not load still has its folder, whose paths and name go.
            let root = fastgate_workspace::config::find(&options.find).ok();
            let root = root.map(|(root, _)| root);
            return Self {
                names: redact::project_names(root.as_deref(), None),
                root,
                config,
                ..Self::default()
            };
        };
        let id = crate::runview::project_id(&loaded).ok();
        Self {
            names: redact::project_names(Some(&loaded.root), id.as_ref().map(|i| i.as_str())),
            secrets: fastgate_workspace::config::show::secret_values(&loaded),
            root: Some(loaded.root),
            config,
        }
    }
}

#[cfg(feature = "schema")]
fn config_files(options: &fastgate_workspace::config::LoadOptions) -> Vec<PathBuf> {
    fastgate_workspace::config::catalogue::config_files(options)
}

/// A build without the config's schema cannot list the project's files; the home's own still
/// go in.
#[cfg(not(feature = "schema"))]
fn config_files(_: &fastgate_workspace::config::LoadOptions) -> Vec<PathBuf> {
    Vec::new()
}

/// The names of every project whose runs the home keeps, from the ID each per-project folder
/// holds, so no project's name is left in another project's logs or in the store's rows.
fn known_projects(home: &Path) -> Vec<String> {
    let areas = [
        fastgate_store::Area::Logs,
        fastgate_store::Area::Runs,
        fastgate_store::Area::Cache,
    ];
    let mut names = Vec::new();
    for area in areas {
        let Ok(folders) = std::fs::read_dir(area.path(home)) else {
            continue;
        };
        for folder in folders.flatten() {
            let file = folder.path().join(fastgate_store::PROJECT_ID_FILE);
            if let Ok(id) = std::fs::read_to_string(file) {
                names.extend(redact::project_names(None, Some(id.trim())));
            }
        }
    }
    names.sort();
    names.dedup();
    names
}
