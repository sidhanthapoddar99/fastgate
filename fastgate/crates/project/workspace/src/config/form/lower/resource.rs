//! From the files in `resources/` to the services of the model.

use crate::config::de::Sourced;
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::keys::resource::{Resource, Service};
use crate::config::form::keys::words::{
    CommandLine, Fresh, Launch, ResourceOptions, ResourceUse, Text, Texts,
};
use crate::config::keys::resource::{ResourceCache, ResourceCommand, ResourceDef, Share};
use crate::config::keys::service::{Refresh, ServiceDef};
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use std::collections::{BTreeMap, BTreeSet};

/// Every resource of the project, by the name of its file.
pub type Files = BTreeMap<String, Sourced<Resource>>;

/// What each check wants, by the check's name.
pub type Uses = BTreeMap<String, Vec<Sourced<ResourceUse>>>;

/// What `checks` says for the commands of every service.
#[derive(Debug, Clone, Copy, Default)]
pub struct Around<'a> {
    pub wrap: &'a [String],
    pub keep: &'a [Text],
}

/// The services of the model, and which of them each check uses.
#[derive(Debug, Default)]
pub struct Services {
    pub defs: BTreeMap<String, Sourced<ResourceDef>>,
    pub of: BTreeMap<String, Texts>,
}

/// One definition of each service as it is, and one more for each other way that a check wants it.
pub fn services(
    files: &Files,
    uses: &Uses,
    around: Around<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Services {
    let mut made = Services::default();
    for (file, resource) in files {
        for (own, service) in resource.value.parts() {
            let def = placed(
                &resource.value.services[own],
                def(file, own, service, around, faults),
            );
            made.defs.insert(full(file, own), def);
        }
    }
    for (check, uses) in uses {
        let mut names = Texts::new();
        for at in uses {
            match wanted(files, at, &mut made.defs, faults) {
                Ok(more) => names.extend(more.into_iter().map(|name| placed(at, name))),
                Err(why) => faults.push(at.diagnostic(&BAD_VALUE, why)),
            }
        }
        made.of.insert(check.clone(), names);
    }
    made
}

/// The names that these services give the tests. An entry that names nothing is told elsewhere.
fn exported<'a>(
    files: &'a Files,
    uses: impl IntoIterator<Item = &'a Sourced<ResourceUse>>,
) -> BTreeSet<&'a str> {
    let names = uses
        .into_iter()
        .filter_map(|at| Some(at.value.parts().ok()?.0));
    let services = names.filter_map(|name| behind(files, name).ok()).flatten();
    let services = services.filter_map(|name| {
        let (file, own) = name.split_once('.')?;
        files.get(file)?.value.services.get(own)
    });
    let names = services.flat_map(|service| &service.value.export);
    names.map(|name| name.value.as_str()).collect()
}

/// The names that services give, seen from one check.
pub(super) struct Served<'a> {
    /// What its own services give.
    pub(super) here: BTreeSet<&'a str>,
    /// What any service of its boundary gives, and any service of the project. A variable of the
    /// boundary or of the project that names one of them is left out where the check has no such
    /// service.
    pub(super) boundary: BTreeSet<&'a str>,
    pub(super) project: BTreeSet<&'a str>,
}

impl<'a> Served<'a> {
    pub(super) fn new(
        files: &'a Files,
        boundary: &'a Boundary,
        own: impl IntoIterator<Item = &'a Sourced<ResourceUse>>,
    ) -> Self {
        let groups = boundary.test.iter().flat_map(BTreeMap::values);
        let groups = groups.flat_map(|group| &group.value.resources);
        let custom = boundary
            .custom
            .values()
            .flat_map(|custom| &custom.value.resources);
        let all = files.values().flat_map(|file| file.value.services.values());
        let all = all.flat_map(|service| &service.value.export);
        Self {
            here: exported(files, own),
            boundary: exported(files, boundary.resources.iter().chain(groups).chain(custom)),
            project: all.map(|name| name.value.as_str()).collect(),
        }
    }
}

/// `value` at the place of `at`.
fn placed<T, U>(at: &Sourced<T>, value: U) -> Sourced<U> {
    Sourced {
        value,
        source: at.source.clone(),
        key: at.key.clone(),
    }
}

fn full(file: &str, own: &str) -> String {
    format!("{file}.{own}")
}

/// The names of the definitions behind one entry of `resources`, which are in `defs` afterwards.
fn wanted(
    files: &Files,
    at: &Sourced<ResourceUse>,
    defs: &mut BTreeMap<String, Sourced<ResourceDef>>,
    faults: &mut Vec<Diagnostic>,
) -> Result<Vec<String>, String> {
    let several = |_| "one entry names one service, so give each a line of its own";
    let (name, options) = at.value.parts().map_err(several)?;
    let services = behind(files, name)?;
    let plain = ResourceOptions::default();
    let options = options.map_or(&plain, |options| &options.value);
    let has = |service: &String, arg: &String| {
        let service = defs[service].value.service.as_ref();
        service.is_some_and(|service| service.args.contains_key(arg))
    };
    for (arg, value) in &options.args {
        if !services.iter().any(|service| has(service, arg)) {
            let why = format!("`{name}` has no `args` called `{arg}`");
            faults.push(value.diagnostic(&BAD_VALUE, why));
        }
    }
    let one = |service: String| {
        let mut def = defs[&service].clone();
        let name = service + &ask(&mut def.value, options);
        defs.entry(name.clone()).or_insert(def);
        name
    };
    Ok(services.into_iter().map(one).collect())
}

/// The full names of the services that `name` stands for.
fn behind(files: &Files, name: &str) -> Result<Vec<String>, String> {
    let file = name.split('.').next().unwrap_or(name);
    let found = files.get(file).ok_or_else(|| {
        format!("no service is called `{name}`: there is no .fastgate/resources/{file}.yaml")
    })?;
    let all = || found.value.services.keys().map(|own| full(file, own));
    if name == file {
        return Ok(all().collect());
    }
    if all().any(|known| known == name) {
        return Ok(vec![name.to_owned()]);
    }
    let known = all().map(|name| format!("`{name}`")).collect::<Vec<_>>();
    Err(format!(
        "no service is called `{name}`, only {}",
        known.join(", ")
    ))
}

/// Makes `def` what `options` ask for, and tells how its name ends then.
fn ask(def: &mut ResourceDef, options: &ResourceOptions) -> String {
    let Some(service) = &mut def.service else {
        return String::new();
    };
    let mut args = Vec::new();
    for (name, value) in &options.args {
        if let Some(own) = service.args.get_mut(name) {
            own.clone_from(&value.value);
            args.push(format!("{name}={}", value.value));
        }
    }
    let mut way = match args.is_empty() {
        true => String::new(),
        false => format!(" ({})", args.join(", ")),
    };
    // People see the values too, because they make a service of its own.
    service.name.push_str(&way);
    let (refresh, word) = match options.refresh.as_ref().map(|fresh| fresh.value) {
        None | Some(Fresh::Switch(false)) => (Refresh::Run, ""),
        Some(Fresh::Switch(true)) => (Refresh::Group, " refresh"),
        Some(Fresh::Word(_)) => (Refresh::EachTest, " each-test"),
    };
    way.push_str(word);
    if refresh != Refresh::Run {
        def.share = Share::PerWorker;
    }
    service.refresh = refresh;
    if let Some(most) = &options.at_once {
        service.group_at_once = Some(most.value);
        way.push_str(&format!(" at-once={}", most.value));
    }
    way
}

/// The commands of a service, with the words before each that the project wants.
struct Lines<'a>(&'a [String]);

impl Lines<'_> {
    fn one(&self, line: Launch) -> ResourceCommand {
        let mut words = line.words;
        words.value.splice(0..0, self.0.iter().cloned());
        ResourceCommand {
            background: line.background.then(|| placed(&words, true)),
            run: words,
            env: BTreeMap::new(),
        }
    }

    fn all(&self, lines: impl IntoIterator<Item = Sourced<CommandLine>>) -> Vec<ResourceCommand> {
        let front = |words| Launch {
            words,
            background: false,
        };
        lines
            .into_iter()
            .map(|words| self.one(front(words)))
            .collect()
    }
}

/// The service as it is.
fn def(
    file: &str,
    own: &str,
    service: Service,
    around: Around<'_>,
    faults: &mut Vec<Diagnostic>,
) -> ResourceDef {
    if let Some(root) = &service.root {
        // The commands would start somewhere else than their author wrote.
        faults.push(root.diagnostic(&BAD_VALUE, "`root` of a service is not built yet"));
    }
    let lines = Lines(around.wrap);
    let run = service.run.iter().flat_map(Sourced::launches);
    let run: Vec<_> = run.map(|line| lines.one(line)).collect();
    let steps = service.refresh.as_ref().map(Sourced::steps);
    let (refresh, end) = steps.as_ref().map_or_else(Default::default, |steps| {
        let end = steps.cleanup.as_ref().map(Sourced::lines);
        (steps.run.lines(), end.unwrap_or_default())
    });
    let ended = |at: &Sourced<_>| placed(at, lines.all(at.lines()));
    // A program that fastgate watches ends with the run, and the service with it.
    let watched = run.iter().any(|line| line.background.is_some());
    let release = service.cleanup.as_ref().map(ended).unwrap_or_default();
    let again = service.reuse.as_ref().is_some_and(|reuse| !reuse.value);
    let start = lines.all(refresh);
    ResourceDef {
        share: Share::Run,
        cache: again.then_some(ResourceCache::Never),
        prepare: run,
        release: (!watched).then_some(release),
        ready: lines.all(service.ready.clone()),
        start: service
            .refresh
            .as_ref()
            .map(|at| placed(at, start))
            .unwrap_or_default(),
        stop: lines.all(end),
        copies: None,
        max_copies: None,
        memory: None,
        identity: None,
        inputs: service.reads.clone(),
        service: Some(special(file, own, service, around, faults)),
    }
}

/// What only a service has.
fn special(
    file: &str,
    own: &str,
    service: Service,
    around: Around<'_>,
    faults: &mut Vec<Diagnostic>,
) -> ServiceDef {
    let limit = service.limit.as_ref().and_then(|limit| {
        let time = fastgate_base::duration::parse(&limit.value);
        let time = time.map_err(|why| faults.push(limit.diagnostic(&BAD_VALUE, why)));
        u64::try_from(time.ok()?.as_millis()).ok()
    });
    let beside = |other: Text| {
        let name = full(file, &other.value);
        placed(&other, name)
    };
    let args = service.args.into_iter();
    ServiceDef {
        name: full(file, own),
        refresh: Refresh::Run,
        several: service
            .refresh
            .is_some_and(|refresh| refresh.steps().several.value),
        request: service.request,
        env: service.env,
        args: args.map(|(name, at)| (name, at.value)).collect(),
        export: service.export,
        at_once: service.at_once.map(|most| most.value),
        group_at_once: None,
        depends_on: service.depends_on.into_iter().map(beside).collect(),
        writes: service.writes,
        root: None,
        keep: around.keep.iter().map(|name| name.value.clone()).collect(),
        limit_ms: limit,
    }
}

#[cfg(test)]
mod tests;
