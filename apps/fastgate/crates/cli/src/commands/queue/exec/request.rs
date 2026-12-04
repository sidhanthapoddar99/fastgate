use super::super::project::Project;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::{Ask, Class, Priority, Request, RunId};

/// The request the flags and the project make.
pub(super) fn request(project: &Project, m: &ArgMatches) -> Result<Request, Failure> {
    let (min, max) = threads(m.get_one::<String>("threads").map_or("1", String::as_str))?;
    let target = m
        .get_one::<String>("target")
        .cloned()
        .unwrap_or_else(|| "exec".into());
    let memory = match m.get_one::<String>("memory") {
        Some(text) => memory(text)?,
        None => u64::from(max) << 30,
    };
    let run = match m.get_one::<String>("run") {
        Some(id) => RunId::new(id)?,
        None => RunId::generate(),
    };
    Ok(Request {
        run,
        project: project.id.clone(),
        worktree: project.root.clone(),
        target,
        class: if m.get_flag("speculative") {
            Class::Speculative
        } else if m.get_flag("edit") {
            Class::Edit
        } else {
            Class::Suite
        },
        priority: if m.get_flag("landing") {
            Priority::Landing
        } else {
            Priority::Normal
        },
        ask: Ask {
            threads_min: min,
            threads_max: max,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: project.cap,
        expected_ms: None,
        checkout_cap: project.checkout_cap,
    })
}

/// `N` or `MIN-MAX`, each at least 1.
fn threads(text: &str) -> Result<(u32, u32), Failure> {
    let (a, b) = text.split_once('-').unwrap_or((text, text));
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(min), Ok(max)) if min >= 1 && max >= min => Ok((min, max)),
        _ => Err(Diagnostic::error(
            &fastgate_diag::codes::cli::USAGE,
            format!("`--threads {text}`: write a count such as `4`, or a range such as `2-8`"),
        )
        .into()),
    }
}

fn memory(text: &str) -> Result<u64, Failure> {
    use fastgate_config::amount::{Amount, Unit, parse};
    match parse(text, Unit::Memory) {
        Ok(Amount::Count(n)) if n > 0 => Ok(n),
        _ => Err(Diagnostic::error(
            &code::BAD_AMOUNT,
            format!("`--memory {text}`: write a size above zero, such as `4GiB` or `512MiB`"),
        )
        .into()),
    }
}

