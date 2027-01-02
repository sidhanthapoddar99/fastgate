//! What a pass of a unit's check rests on, so a later run can answer an unchanged check from it.
//! One of some files alone rests on all of them too. What the tool then says it read is held against
//! this, and a file that is missing here leaves no pass.

use super::{checked_args, launch};
use crate::run::{Control, Ctx};
use crate::tools::{self, PassReads};
use fastgate_workspace::check::{ClippyOptions, Discovery, Unit};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The inputs of one unit's check.
pub struct Basis {
    /// The program that starts, and then each word and setting that decides what it does.
    pub words: Vec<String>,
    /// The words of the same check without kept state. The state changes no finding, so a failure
    /// contradicts the passes of both.
    pub stateless: Vec<String>,
    /// Files that count by content, wherever they lie: the programs, and the config files.
    pub files: Vec<PathBuf>,
    /// The kinds of the project's files that the tool opens.
    pub reads: PassReads,
    /// The environment whose packages the tool loads.
    pub python: Option<PathBuf>,
}

/// The basis of `unit`, which reads `configs`, as one look found them. Every other file counts by
/// its kind, so an edit of one that the tool never opens keeps the pass.
/// `None` for a tool whose passes nobody keeps, and for one that could not be read. An error for a
/// unit whose passes fastgate would keep if it could look at each program it starts.
pub fn basis(
    unit: &Unit,
    root: &Path,
    configs: &BTreeSet<String>,
) -> Result<Option<Basis>, launch::Unseen> {
    let Some(reads) = tools::pass_reads(unit.tool) else {
        return Ok(None);
    };
    match launch::starts(unit, root) {
        Ok(launch::Starts {
            unseen: Some(unseen),
            ..
        }) => Err(unseen),
        Ok(starts) => Ok(seen(unit, root, configs, (reads, starts))),
        Err(_) => Ok(None),
    }
}

fn seen(
    unit: &Unit,
    root: &Path,
    configs: &BTreeSet<String>,
    (reads, starts): (PassReads, launch::Starts),
) -> Option<Basis> {
    let launch::Starts {
        programs, files, ..
    } = starts;
    let mut plain = unit.clone();
    plain.incremental = false;
    let stateless = words(&plain, root, &programs, reads.operand.is_some())?;
    let words = words(unit, root, &programs, reads.operand.is_some())?;
    let mut files: Vec<_> = files.into_iter().map(PathBuf::from).collect();
    let python = tools::environment_of(unit, root, &files);
    let source = |path: &&Path| {
        let ending = path.extension().and_then(|ending| ending.to_str());
        ending.is_some_and(|ending| reads.endings.contains(&ending))
    };
    // The kinds count in the checkout alone, so a config outside counts here whatever its kind.
    let configs = configs.iter().map(Path::new);
    let configs = configs.filter(|path| path.is_absolute() || !source(path));
    let configs = configs.map(|path| root.join(path));
    files.extend(configs.filter(|path| path.is_file()));
    Some(Basis {
        words,
        stateless,
        files,
        reads,
        python,
    })
}

/// Takes the unit apart by name, so a setting added later does not compile until it counts here or
/// is left out with its reason.
fn words(
    unit: &Unit,
    root: &Path,
    programs: &[PathBuf],
    only_operands: bool,
) -> Option<Vec<String>> {
    let Unit {
        // A pass answers for each unit that makes the same call.
        name: _,
        tool,
        root: _,
        paths,
        launcher,
        executable: _,
        version,
        // In the words below.
        project_file: _,
        args,
        clippy: ClippyOptions {
            all_targets,
            no_deps,
        },
        incremental,
    } = unit;
    let ctx = Ctx {
        root,
        project_files: &[],
        threads: 1,
        limit: Duration::ZERO,
        control: Control::default(),
    };
    let argv = checked_args(unit, &ctx).ok()?;
    let programs = programs.iter().map(|path| path.display().to_string());
    let mut words: Vec<String> = programs.collect();
    let settings = [
        tool.name(),
        version,
        if *incremental { "incremental" } else { "" },
        if *all_targets { "all-targets" } else { "" },
        if *no_deps { "no-deps" } else { "" },
    ];
    words.extend(settings.map(str::to_owned));
    // Older checks credited files without keeping what the tool left out.
    if tool.discovery() != Discovery::ProjectFile {
        words.push("file-coverage-v2".to_owned());
    }
    // Separate the two proof rules even if a checkout holds only operands.
    // The older program must not accept a pass from the narrower inventory.
    if only_operands {
        words.push("explicit-operands-v1".to_owned());
    }
    // A thread limit changes no finding, so it is in no key.
    for part in [launcher, &argv.head, args, &argv.tail, paths] {
        words.push(part.len().to_string());
        words.extend(part.iter().cloned());
    }
    Some(words)
}
