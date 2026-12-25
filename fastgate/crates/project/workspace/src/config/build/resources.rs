//! Validate complete service definitions and the names a test will actually receive.

use super::{names, values};
use crate::config::build::runs::{PytestWorkers, RunKind, Suite, SuiteTool};
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::{Bindings, Copies, ResourceCommand, ResourceDef, Share};
use crate::config::keys::service::Refresh;
use crate::select::{Pattern, model::exact};
use fastgate_base::path::project_path;
use fastgate_diag::{Diagnostic, codes::config as code};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::path::Path;

pub(super) fn check(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    let mut seen = BTreeMap::new();
    for (name, def) in &file.resource {
        if let Some(service) = &def.value.service {
            super::services::check(file, def, service, faults);
            continue;
        }
        names::check_name(name, def, "resource", faults);
        if let Some(first) = seen.insert(name.to_ascii_lowercase(), &def.source) {
            faults.push(def.diagnostic(
                &code::BAD_NAME,
                format!(
                    "resource names differ only by case at {first} and {}",
                    def.source
                ),
            ));
        }
        recipe(&def.value, faults);
    }
}

/// The secrets that the services of `file` have in plain words.
pub(super) fn open_secrets(file: &ProjectFile) -> BTreeSet<String> {
    let services = file.resource.values();
    let services = services.filter_map(|def| def.value.service.as_ref());
    let vars = services.flat_map(|service| {
        let env = service.env.iter().map(|(k, v)| (k, &v.value));
        env.chain(&service.args)
    });
    let found = fastgate_base::secret::values(vars.map(|(k, v)| (k.as_str(), v.as_str())));
    found.into_iter().map(str::to_owned).collect()
}

/// The files of the checkout that a resource names as its inputs, with the file that defines it.
pub(super) fn inputs(def: &Sourced<ResourceDef>, root: &Path) -> impl Iterator<Item = Pattern> {
    let file = def.source.file().and_then(Path::to_str);
    let file = file.and_then(|file| project_path(root, file));
    let file = file.map(|file| Pattern::in_file(exact(&file), root));
    def.value.input_patterns(root).into_iter().chain(file)
}

/// Validate an inherited list once on its boundary.
pub(super) fn target(file: &ProjectFile, target: &TargetDef, faults: &mut Vec<Diagnostic>) {
    let Some(list) = target.resources.as_deref().filter(|v| !v.is_empty()) else {
        return;
    };
    let inherited = target
        .boundary
        .as_ref()
        .and_then(|name| file.boundary.get(&name.value))
        .and_then(|boundary| boundary.value.resources.as_ref())
        .and_then(|defaults| defaults.first());
    if inherited.is_none_or(|first| first.source != list[0].source) {
        references(file, list, faults);
    }
}

pub(super) fn pytest_batch(
    file: &ProjectFile,
    target: &TargetDef,
    run: &mut crate::config::Run,
    faults: &mut Vec<Diagnostic>,
) {
    super::services::group(file, target, run, faults);
    let list = target.resources.as_deref().unwrap_or_default();
    let private = || {
        list.iter().filter_map(|binding| {
            let def = &file.resource.get(&binding.value)?.value;
            (def.share == Share::PerWorker && def.service.is_none())
                .then_some((binding, def.copies()))
        })
    };
    // Each process of a whole pytest has its own copy of a private resource, so their number has to
    // be known before the first one starts. Services give the whole group one set of variables.
    if let RunKind::Suite(Suite { tool, .. }) = &mut run.kind
        && let SuiteTool::Pytest {
            split: false,
            batch,
            ..
        } = tool
        && let Some((binding, _)) = private().next()
    {
        // pytest itself says later whether its own settings change that number.
        match SuiteTool::workers_of_args(target) {
            PytestWorkers::Fixed(count) => *batch = NonZeroU32::new(count.saturating_add(1)),
            _ => faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                "count the pytest controller and use at most one fixed local worker count",
            )),
        }
    }
    let width = run.kind.suite().and_then(|s| s.pytest_batch_width());
    if let Some((binding, min)) = private().find_map(|(binding, copies)| match copies {
        Copies::Range { min, .. } => Some((binding, min)),
        Copies::Exact(_) => None,
    }) {
        if width.is_none()
            || target.database.is_some()
            || private().count() != 1
            || SuiteTool::sets_worker_count(target)
            || SuiteTool::restarts_workers(target)
        {
            faults.push(binding.diagnostic(&code::BAD_VALUE,
                "a copies range needs whole-suite pytest with split = false, one private resource and no explicit worker count, restart or loop"));
        } else if min > 2 && !run.kind.parallel() {
            faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                format!("`parallel = false` starts one pytest worker, and the smallest number of copies is for {}", min - 1),
            ));
        }
        // fastgate starts one worker for each thread of the target, as `auto` does.
        if let RunKind::Suite(Suite {
            tool: SuiteTool::Pytest { workers, .. },
            ..
        }) = &mut run.kind
        {
            *workers = PytestWorkers::Told(u32::MAX);
        }
        return;
    }
    let Some(width) = width else { return };
    for (binding, copies) in private() {
        let Copies::Exact(copies) = copies else {
            continue;
        };
        let copies = copies.get();
        if copies != width {
            let hint = if copies == 1 {
                "omit xdist for a single copy".to_owned()
            } else {
                format!("set args = [\"--numprocesses={}\"]", copies - 1)
            };
            faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                format!(
                    "resource {} has {copies} copies. Count the pytest controller and {hint}",
                    binding.value
                ),
            ));
        }
    }
}

pub(super) fn references(
    file: &ProjectFile,
    list: &[Sourced<String>],
    faults: &mut Vec<Diagnostic>,
) {
    let mut seen = BTreeSet::new();
    for binding in list {
        let name = &binding.value;
        if !file.resource.contains_key(name) {
            faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                format!("unknown resource `{name}`, define it in .fastgate/resources/{name}.yaml"),
            ));
        } else if !seen.insert(name) {
            faults
                .push(binding.diagnostic(&code::BAD_VALUE, format!("duplicate resource `{name}`")));
        }
    }
}

fn recipe(def: &ResourceDef, faults: &mut Vec<Diagnostic>) {
    if let Some(n) = &def.copies
        && let Copies::Range { min, max } = n.value
        && (min < 2 || min > max || def.release.is_some() || def.max_copies.is_some())
    {
        faults.push(n.diagnostic(
            &code::BAD_VALUE,
            "a copies range needs 2 <= min <= max and no release or max-copies",
        ));
    }
    if let Some(n) = &def.copies
        && def.fixed_copies() != Some(1)
        && (def.share != Share::PerWorker || def.ready.is_empty())
    {
        faults.push(n.diagnostic(
            &code::BAD_VALUE,
            "multiple copies require per-worker sharing and a ready command",
        ));
    }
    if let Some(size) = &def.memory
        && def.memory().is_none()
    {
        faults.push(size.diagnostic(
            &code::BAD_VALUE,
            "use a size above zero, such as 768MiB, for memory",
        ));
    }
    for input in &def.inputs {
        if let Err(why) = crate::select::matcher::project_glob(&input.value) {
            faults.push(input.diagnostic(&code::BAD_VALUE, why));
        }
    }
    if def.start.value.is_empty() {
        faults.push(
            def.start
                .diagnostic(&code::BAD_VALUE, "give a start command"),
        );
    }
    if let Some(cmd) = &def.identity {
        command(cmd, &def.bindings(), false, faults);
    }
    let prepared = (!def.prepare.is_empty()).then_some("");
    let identity = def.identity.as_ref().map(|_| "");
    let mut bound = Bindings {
        prepared,
        generation: def.release.as_ref().map(|_| ""),
        id: Some(""),
        dir: Some(""),
        port: Some(""),
        output: Some(""),
        identity,
        memory: def.memory(),
        values: None,
    };
    generation(def, &bound, faults);
    for (index, cmd) in def.start.value.iter().enumerate() {
        let last = index + 1 == def.start.value.len();
        let output = (!cmd.background.as_ref().is_some_and(|b| b.value)).then_some("");
        command(cmd, &Bindings { output, ..bound }, last, faults);
        if let Some(bg) = &cmd.background
            && bg.value
            && def.ready.is_empty()
        {
            faults.push(bg.diagnostic(
                &code::BAD_VALUE,
                "a background server needs a ready command",
            ));
        }
    }
    for cmd in &def.ready {
        command(cmd, &bound, false, faults);
    }
    bound.output = None;
    for cmd in &def.stop {
        command(cmd, &bound, false, faults);
    }
}

fn generation(def: &ResourceDef, bound: &Bindings<'_>, faults: &mut Vec<Diagnostic>) {
    if let Some(limit) = &def.max_copies {
        if def.release.is_none() {
            faults
                .push(limit.diagnostic(&code::BAD_VALUE, "max-copies requires a release command"));
        } else if def
            .fixed_copies()
            .is_some_and(|count| limit.value.get() < count)
        {
            faults.push(limit.diagnostic(&code::BAD_VALUE, "copies exceeds max-copies"));
        }
    }
    let files = Bindings {
        prepared: bound.prepared,
        identity: bound.identity,
        ..def.bindings()
    };
    let prepare = if def.release.is_some() { bound } else { &files };
    for cmd in &def.prepare {
        command(cmd, prepare, false, faults);
    }
    let Some(release) = &def.release else { return };
    if release.value.is_empty() || def.prepare.is_empty() || def.ready.is_empty() {
        faults.push(release.diagnostic(
            &code::BAD_VALUE,
            "a live resource requires nonempty prepare, ready and release commands",
        ));
    }
    let retire = Bindings {
        output: None,
        ..*bound
    };
    for cmd in &release.value {
        command(cmd, &retire, false, faults);
    }
}

fn command(
    cmd: &ResourceCommand,
    bound: &Bindings<'_>,
    last_start: bool,
    faults: &mut Vec<Diagnostic>,
) {
    faults.extend(values::command_fault(&cmd.run));
    if let Some(bg) = &cmd.background
        && !last_start
    {
        faults.push(bg.diagnostic(
            &code::BAD_VALUE,
            "background belongs only on the last start command",
        ));
    }
    let argv = &cmd.run.value;
    if argv
        .first()
        .is_some_and(|tool| tool.contains(['{', '}', '\0']))
    {
        faults.push(
            cmd.run
                .diagnostic(&code::BAD_VALUE, "use a literal program name"),
        );
    }
    let valid = |text: &str| !text.contains('\0') && bound.expand(text).is_ok();
    // The message names the key when that is all the text lacks.
    let keyed = Bindings {
        memory: Some(0),
        ..*bound
    };
    let unset = |text: &str| bound.memory.is_none() && keyed.expand(text).is_ok();
    let refused = |text: &str, place: &str| {
        if unset(text) {
            format!("`{{memory}}` in {place} needs the resource's `memory` key")
        } else {
            format!("invalid resource placeholder in {place}")
        }
    };
    for (key, value) in &cmd.env {
        let name = key.to_ascii_uppercase();
        if key.is_empty() || key.contains(['=', '\0']) || name.starts_with("FASTGATE_") {
            faults.push(value.diagnostic(&code::BAD_VALUE, "invalid or reserved command variable"));
        }
        if !valid(&value.value) {
            faults.push(value.diagnostic(
                &code::BAD_VALUE,
                refused(&value.value, "command environment"),
            ));
        }
    }
    if let Some(arg) = argv.iter().skip(1).find(|arg| !valid(arg)) {
        faults.push(
            cmd.run
                .diagnostic(&code::BAD_VALUE, refused(arg, "command arguments")),
        );
    }
}

pub(in crate::config) fn unused(file: &ProjectFile) -> Vec<Diagnostic> {
    if file.resource.is_empty() {
        return Vec::new();
    }
    let used: BTreeSet<_> = file
        .target
        .values()
        .filter_map(|target| target.value.resources.as_ref())
        .flatten()
        .map(|name| &name.value)
        .collect();
    let services = file.resource.values();
    let services = services.filter_map(|def| Some((def, def.value.service.as_ref()?)));
    // Each way that a group asks for a service has a definition, and the plain one comes first.
    let copied: BTreeSet<_> = services
        .clone()
        .filter(|(_, service)| service.refresh == Refresh::EachTest)
        .map(|(_, service)| &service.name)
        .collect();
    let mut told = BTreeSet::new();
    let services = services
        .filter(|(_, service)| told.insert(&service.name))
        .map(|(def, service)| {
            super::services::surprises(def, service, copied.contains(&service.name))
        });
    let mut found: Vec<_> = services.flatten().collect();
    let unused = file
        .resource
        .iter()
        .filter(|(name, def)| !used.contains(name) && def.value.service.is_none())
        .map(|(name, def)| {
            def.source.place(
                Diagnostic::warning(
                    &code::UNUSED_RESOURCE,
                    format!("no test target uses resource `{name}`"),
                ),
                &def.key,
            )
        });
    found.extend(unused);
    found
}
