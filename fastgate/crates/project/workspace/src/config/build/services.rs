//! What makes a service whole, and what a group of tests can ask of it.

use super::values;
use crate::config::Run;
use crate::config::build::runs::{RunKind, SuiteTool};
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::{ResourceCommand, ResourceDef};
use crate::config::keys::service::{PROJECT, Refresh, ServiceDef};
use crate::config::keys::words::expand;
use fastgate_base::env::resource_output_name;
use fastgate_diag::{Diagnostic, codes::config as code};
use std::collections::BTreeMap;

pub(super) fn check(
    file: &ProjectFile,
    at: &Sourced<ResourceDef>,
    service: &ServiceDef,
    faults: &mut Vec<Diagnostic>,
) {
    let (name, def) = (&service.name, &at.value);
    if def.prepare.is_empty() && def.start.value.is_empty() {
        let why = format!("`{name}` has nothing to do: give it `run` or `refresh`");
        faults.push(at.diagnostic(&code::BAD_VALUE, why));
    }
    for input in &def.inputs {
        if let Err(why) = crate::select::matcher::project_glob(&input.value) {
            faults.push(input.diagnostic(&code::BAD_VALUE, why));
        }
    }
    for write in &service.writes {
        let own = write.value.strip_prefix('!').unwrap_or(&write.value);
        if let Err(why) = crate::select::matcher::project_glob(own) {
            faults.push(write.diagnostic(&code::BAD_VALUE, why));
        }
    }
    for line in def.commands() {
        command(line, service, faults);
    }
    let later = def.commands().skip(def.prepare.len());
    for line in later.filter(|line| background(line)) {
        let why = "only a line of a service's `run` can stay in the background";
        faults.push(line.run.diagnostic(&code::BAD_VALUE, why));
    }
    variables(service, faults);
    for other in &service.depends_on {
        if !file.resource.contains_key(&other.value) {
            let why = format!("no service of this file is called `{}`", other.value);
            faults.push(other.diagnostic(&code::BAD_VALUE, why));
        }
    }
    circle(file, service, faults);
}

fn background(line: &ResourceCommand) -> bool {
    line.background.as_ref().is_some_and(|b| b.value)
}

fn command(line: &ResourceCommand, service: &ServiceDef, faults: &mut Vec<Diagnostic>) {
    faults.extend(values::command_fault(&line.run));
    let words = &line.run.value;
    if words
        .first()
        .is_some_and(|tool| tool.contains(['{', '}', '\0']))
    {
        let why = "a line starts with the name of a program, not with a value";
        faults.push(line.run.diagnostic(&code::BAD_VALUE, why));
    }
    for word in words.iter().skip(1) {
        text(word, &line.run, service, faults);
    }
}

/// Every name in the braces of `text` has a value, whichever it will be.
fn text<T>(text: &str, at: &Sourced<T>, service: &ServiceDef, faults: &mut Vec<Diagnostic>) {
    let made = expand(text, |name| {
        let known = service.knows(name).then(String::new);
        known.ok_or_else(|| {
            format!(
                "`{{{name}}}` has no value in `{}`: it is no name of `args`, `request` or `env`",
                service.name
            )
        })
    });
    let why = match made {
        Ok(_) if !text.contains('\0') => return,
        Ok(_) => "a value holds no zero byte".to_owned(),
        Err(why) => why,
    };
    faults.push(at.diagnostic(&code::BAD_VALUE, why));
}

fn variables(service: &ServiceDef, faults: &mut Vec<Diagnostic>) {
    for (name, value) in &service.env {
        text(&value.value, value, service, faults);
        let upper = name.to_ascii_uppercase();
        if name.is_empty() || name.contains(['=', '\0']) || upper.starts_with("FASTGATE_") {
            let why = format!("`{name}` is no name for a variable of a service");
            faults.push(value.diagnostic(&code::BAD_VALUE, why));
        }
    }
    let given = service.request.keys().map(String::as_str).chain([PROJECT]);
    let given: BTreeMap<_, _> = given
        .map(|name| (name.to_owned(), "1".to_owned()))
        .collect();
    // A name without a value was told above.
    if faults.is_empty()
        && let Err((name, why)) = service.values(&given)
        && let Some(value) = service.env.get(&name)
    {
        faults.push(value.diagnostic(&code::BAD_VALUE, why));
    }
    for (name, at) in &service.request {
        if !resource_output_name(name) {
            let why = format!("`{name}` cannot be asked for: the name has another use");
            faults.push(at.diagnostic(&code::BAD_VALUE, why));
        }
        if service.env.contains_key(name) || service.args.contains_key(name) {
            let why = format!("`{name}` stands in `request` and has another value too");
            faults.push(at.diagnostic(&code::BAD_VALUE, why));
        }
    }
    for name in service
        .export
        .iter()
        .filter(|n| !resource_output_name(&n.value))
    {
        let why = format!(
            "`{}` cannot reach a test: the name has another use",
            name.value
        );
        faults.push(name.diagnostic(&code::BAD_VALUE, why));
    }
}

/// A circle is told once, at the first of its services.
fn circle(file: &ProjectFile, service: &ServiceDef, faults: &mut Vec<Diagnostic>) {
    let waits = |name: &str| {
        let def = file.resource.get(name);
        let service = def.and_then(|def| def.value.service.as_ref());
        service.map_or(&[][..], |service| &service.depends_on)
    };
    let Some((circle, at)) = super::circle::circle([service.name.as_str()], waits) else {
        return;
    };
    if circle.split(" → ").min() == Some(&service.name) {
        let why = format!("these services wait for each other: {circle}");
        faults.push(at.diagnostic(&code::BAD_VALUE, why));
    }
}

/// What the group `target` asks of its services.
pub(super) fn group(
    file: &ProjectFile,
    target: &TargetDef,
    run: &Run,
    faults: &mut Vec<Diagnostic>,
) {
    let mut exported = BTreeMap::<&str, &str>::new();
    for asked in target.resources.as_deref().unwrap_or_default() {
        let def = file.resource.get(&asked.value).map(|def| &def.value);
        let Some((def, service)) = def.and_then(|def| Some((def, def.service.as_ref()?))) else {
            continue;
        };
        for name in &service.export {
            let first = exported.insert(&name.value, &service.name);
            if let Some(first) = first {
                let why = format!(
                    "`{first}` and `{}` both give the tests `{}`",
                    service.name, name.value
                );
                faults.push(asked.diagnostic(&code::BAD_VALUE, why));
            }
        }
        // Without this the group would get what another one left there.
        if service.refresh != Refresh::Run && def.prepare.iter().any(background) {
            let why = format!(
                "`{0}` has `background: true`, so it belongs to the whole run and gives no fresh \
                 copies. Take `refresh` off this group, or start `{0}` with `run` and `cleanup` \
                 instead of `background: true`",
                service.name
            );
            faults.push(asked.diagnostic(&code::BAD_VALUE, why));
        } else if service.refresh != Refresh::Run && def.start.value.is_empty() {
            let why = format!(
                "`{}` has no `refresh`, so nothing makes its data fresh for these tests",
                service.name
            );
            faults.push(asked.diagnostic(&code::BAD_VALUE, why));
        } else if service.refresh == Refresh::EachTest && !run.kind.case_resources() {
            let why = format!(
                "{} runs many tests in one program, so each test cannot get its own copy of \
                 `{}`. Use `refresh: true`, or let the tests' own fixture make the copies",
                tool(&run.kind),
                service.name
            );
            faults.push(asked.diagnostic(&code::BAD_VALUE, why));
        }
    }
    taken(target, &exported, faults);
}

/// Each `{NAME}` of the group's variables is one that a service gives its tests.
fn taken(target: &TargetDef, exported: &BTreeMap<&str, &str>, faults: &mut Vec<Diagnostic>) {
    for text in target.resource_env.values() {
        let given = expand(&text.value, |name| {
            let asked = target.request.contains_key(name);
            match asked || name == PROJECT || exported.contains_key(name) {
                true => Ok(String::new()),
                false => Err(format!("no service of this group exports `{name}`")),
            }
        });
        if let Err(why) = given {
            faults.push(text.diagnostic(&code::BAD_VALUE, why));
        }
    }
}

fn tool(kind: &RunKind) -> &'static str {
    let RunKind::Suite(suite) = kind else {
        return "this group";
    };
    match suite.tool {
        SuiteTool::Pytest { .. } => "pytest",
        SuiteTool::Vitest { .. } => "Vitest",
        SuiteTool::Jest => "Jest",
        SuiteTool::Bun { .. } => "Bun",
        SuiteTool::Cmake { .. } => "CTest",
        SuiteTool::Dotnet { .. } => "dotnet test",
    }
}

/// What a service says of itself that will surprise its author, once for each service. `copied`
/// says whether a group asks for a copy for each test.
pub(super) fn surprises(
    def: &Sourced<ResourceDef>,
    service: &ServiceDef,
    copied: bool,
) -> Vec<Diagnostic> {
    let (name, spec) = (&service.name, &def.value);
    let mut told = Vec::new();
    let mut say = |why: String| {
        told.push(
            def.source
                .place(Diagnostic::warning(&code::RESOURCE_INPUT, why), &def.key),
        );
    };
    let ends = spec
        .release
        .as_ref()
        .is_some_and(|lines| !lines.value.is_empty());
    let stays = !spec.prepare.is_empty() && !spec.prepare.iter().any(background);
    if stays && !ends {
        say(format!(
            "nothing ends what `run` of `{name}` started: give it a `cleanup`"
        ));
    }
    if service.export.is_empty() {
        say(format!(
            "`{name}` has no `export`, so the tests get no variable of it"
        ));
    }
    if copied && spec.stop.is_empty() {
        say(format!(
            "`refresh` of `{name}` has no `cleanup`, so its copies stay until the service ends"
        ));
    }
    let project = |line: &ResourceCommand| {
        let words = &line.run.value;
        let has = |word: &str| words.iter().any(|w| w == word);
        let named = |w: &String| w == "-p" || w.starts_with("--project-name");
        has("docker") && has("compose") && !words.iter().any(named)
    };
    if spec.commands().any(project) && !service.env.contains_key("COMPOSE_PROJECT_NAME") {
        say(format!(
            "`docker compose` of `{name}` has no `-p`, so two worktrees would share its containers"
        ));
    }
    told
}

#[cfg(test)]
mod tests;
