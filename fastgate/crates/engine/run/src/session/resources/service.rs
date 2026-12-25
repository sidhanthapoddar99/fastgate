//! A service of the project's own files: what its commands see, and how they run.
//!
//! The values it asked for and what its `run` wrote stand beside its data for as long as it lives,
//! so each run that uses it, and its own `cleanup`, sees the same.
mod commands;
mod copies;
mod place;
mod serve;
use super::{
    Claimed, ResourceFault, ResourceGrant, Session, Workers, cleanup,
    warm::{self, Locked, Scope},
};
use crate::{requested, resource_command::environment};
pub(super) use commands::Fresh;
pub(super) use copies::{Shelf, Taken, beside};
use fastgate_base::fs::regular;
use fastgate_exec::process::capture::Parent;
use fastgate_workspace::config::{
    Loaded,
    keys::{
        recipe::Requested,
        resource::Bindings,
        service::{PROJECT, ServiceDef},
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

pub(super) type Env = BTreeMap<String, String>;

/// The file with a service's [`Values`], in its data folder.
pub(super) const VALUES: &str = "values.json";
/// The folder with what was written for each fresh copy, in the data folder of who asked for it.
pub(super) const COPIES: &str = "copies";
/// What the file of a copy holds when the commands of `refresh` passed and wrote nothing.
pub(super) const UNNAMED: &str = "\n";
/// The most that the commands of one phase may write.
const WRITTEN: usize = 64 * 1024;

/// What a service got and said when it started.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Values {
    /// What fastgate chose for it.
    asked: Env,
    /// What the services gave that it depends on.
    #[serde(default)]
    given: Env,
    /// What its commands wrote.
    pub(super) said: Env,
}

impl Values {
    pub(super) fn draw(service: &ServiceDef, dir: &Claimed, given: Env) -> Result<Self, String> {
        let one =
            |(name, asked): (&String, &fastgate_workspace::config::de::Sourced<Requested>)| {
                let value =
                    requested::draw(asked.value, &dir.path().join(format!("asked-{name}")))?;
                Ok((name.clone(), value))
            };
        Ok(Self {
            asked: service
                .request
                .iter()
                .map(one)
                .collect::<Result<_, String>>()?,
            given,
            said: Env::new(),
        })
    }

    pub(super) fn read(folder: &Path) -> Result<Self, String> {
        let lost = "the values of a running service cannot be read";
        let bytes = regular::read(&folder.join(VALUES), 1 << 20).map_err(|_| lost)?;
        serde_json::from_slice(&bytes.ok_or(lost)?).map_err(|_| lost.into())
    }

    pub(super) fn write(&self, dir: &Claimed) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|_| "cannot write a service's values")?;
        dir.replace(VALUES, &bytes)
    }

    /// The ports that the service asked for.
    pub(super) fn ports<'a>(&'a self, service: &'a ServiceDef) -> impl Iterator<Item = &'a str> {
        let ports = service.request.iter();
        let ports = ports.filter(|(_, asked)| asked.value == Requested::Port);
        ports.filter_map(|(name, _)| self.asked.get(name).map(String::as_str))
    }
}

/// What the commands of a service see.
#[derive(Clone)]
pub(super) struct Told {
    /// The value of each `{NAME}`.
    pub(super) names: Env,
    pub(super) env: Env,
    pub(super) memory: u64,
    /// The time of the commands of one phase.
    pub(super) limit: Option<Duration>,
}

impl Told {
    pub(super) fn new(loaded: &Loaded, name: &str, values: &Values) -> Result<Self, String> {
        let service = definition(loaded, name)?;
        let root = loaded
            .root
            .to_str()
            .ok_or("the project's path is no text")?;
        let mut given = values.asked.clone();
        given.insert(PROJECT.into(), root.into());
        let names = service
            .values(&given)
            .map_err(|(text, why)| format!("`{text}` of `{}`: {why}", service.name))?;
        let mut env = environment();
        env.extend(kept(service));
        env.extend(values.given.clone());
        env.extend(values.asked.clone());
        env.extend(
            service
                .env
                .keys()
                .map(|name| (name.clone(), names[name].clone())),
        );
        env.extend(values.said.clone());
        Ok(Self {
            names,
            env,
            memory: loaded.resource_memory(name),
            limit: service.limit_ms.map(Duration::from_millis),
        })
    }

    pub(super) fn bindings<'a>(&'a self, dir: &'a Claimed) -> Bindings<'a> {
        Bindings {
            dir: dir.path().to_str(),
            memory: Some(self.memory),
            values: Some(&self.names),
            ..Bindings::default()
        }
    }

    /// The variables that reach the tests: those that the service exports, with what was written
    /// for their copy before anything else.
    pub(super) fn exports(&self, service: &ServiceDef, written: &Env) -> Result<Env, String> {
        let one = |name: &fastgate_workspace::config::de::Sourced<String>| {
            let name = &name.value;
            let value = written.get(name).or_else(|| self.env.get(name));
            let value = value.ok_or_else(|| {
                format!(
                    "`{name}` stands in `export` of `{}`, and no command set it",
                    service.name
                )
            })?;
            Ok((name.clone(), value.clone()))
        };
        service.export.iter().map(one).collect()
    }
}

pub(super) fn definition<'a>(loaded: &'a Loaded, name: &str) -> Result<&'a ServiceDef, String> {
    loaded
        .service(name)
        .ok_or_else(|| format!("`{name}` is no service"))
}

/// A service that runs, held for whoever asked, until its receipt is given back.
pub(super) struct Hold {
    pub(super) entry: fastgate_resources::Entry,
    /// Where the holder's own files are, such as those of its fresh copies.
    pub(super) dir: Claimed,
    pub(super) told: Told,
    pub(super) folder: std::path::PathBuf,
}

pub(super) fn hold(
    loaded: &Loaded,
    grant: &dyn ResourceGrant,
    name: &str,
    locked: &Locked<'_>,
    capture: &Session,
) -> Result<Hold, String> {
    let folder = Path::new(&locked.prepared);
    let told = Told::new(loaded, name, &Values::read(folder)?)?;
    let order = loaded.project.resource.len();
    let intent = cleanup::Intent::new(grant, loaded, name, order, Some(locked))?;
    let dir = intent.data.clone();
    capture.recovery_scope()?;
    let entry = intent.register(None, &dir, &told.env, &told.bindings(&dir))?;
    Ok(Hold {
        entry,
        dir,
        told,
        folder: folder.to_owned(),
    })
}

/// The services that a service depends on.
#[derive(Default)]
pub(super) struct Before {
    /// What they give it.
    pub(super) given: Env,
    /// Which of their lives it was made with.
    pub(super) lives: Vec<String>,
}

/// Starts the services that `name` depends on, and holds each for `scope`'s borrower.
pub(super) fn before(
    loaded: &Loaded,
    grant: &dyn ResourceGrant,
    name: &str,
    (until, cancelled): (Instant, Option<&std::sync::atomic::AtomicBool>),
    (parent, borrower): (Parent<'_>, &mut Workers),
) -> Result<Before, ResourceFault> {
    let mut before = Before::default();
    let from = borrower.until;
    for other in loaded.service(name).map_or(&[][..], |s| &s.depends_on) {
        let name = &other.value;
        // Each one can wait for a run, and that is not the time of the next.
        let until = until + borrower.until.saturating_duration_since(from);
        let scope = Scope {
            parent,
            cases: None,
            borrower: &mut *borrower,
        };
        let locked = warm::acquire(loaded, grant, name, None, until, cancelled, scope)?;
        let locked = locked.ok_or_else(|| {
            format!(
                "`{}` lives for one run only, so nothing can depend on it",
                loaded.shown(name)
            )
        })?;
        let held = hold(loaded, grant, name, &locked, &borrower.capture)?;
        let given = held.told.exports(definition(loaded, name)?, &Env::new())?;
        before.given.extend(given);
        before.lives.push(locked.pin.generation.to_string());
        borrower.held.push(held.entry);
    }
    Ok(before)
}

/// The variables of this shell that the project lets through.
fn kept(service: &ServiceDef) -> Env {
    let kept = service.keep.iter();
    kept.filter_map(|name| Some((name.clone(), std::env::var(name).ok()?)))
        .collect()
}

/// Everything that a running service was made of, as one digest: its lines, the files they read, the
/// variables they see and the services it depends on. Two checkouts with the same answer can share
/// it.
pub fn service_content(loaded: &Loaded, name: &str, home: &Path) -> Result<String, String> {
    content(loaded, name, home, &mut Vec::new())
}

fn content(
    loaded: &Loaded,
    name: &str,
    home: &Path,
    open: &mut Vec<String>,
) -> Result<String, String> {
    let service = definition(loaded, name)?;
    if open.iter().any(|outer| outer == name) {
        return Err(format!("`{}` waits for itself", service.name));
    }
    open.push(name.to_owned());
    let spec = &loaded.project.resource[name].value;
    let before = service.depends_on.iter();
    let before = before.map(|other| content(loaded, &other.value, home, open));
    let before = before.collect::<Result<Vec<_>, _>>()?;
    open.pop();
    let root = &loaded.root;
    let until = Instant::now() + Duration::from_secs(60);
    let private = crate::resource_command::private_area(root, home);
    let read = fastgate_cache::declared::explicit_inputs(
        root,
        &spec.input_patterns(root),
        until,
        private.as_deref(),
    );
    let mut files = read.map_err(|why| why.0)?;
    files.extend(crate::verdict_cache::resource_names(
        root,
        spec,
        &spec.bindings(),
    ));
    files.extend(crate::verdict_cache::service_folders(loaded, spec)?);
    files.extend(crate::verdict_cache::service_files(loaded, name)?);
    let files = super::proof::fingerprint(root, files, until, None)?;
    let place = (!service.writes.is_empty()).then_some(root);
    let all = (
        "service/1",
        spec.made(),
        loaded.resource_memory(name),
        kept(service),
        files,
        before,
        place,
    );
    let bytes = serde_json::to_vec(&all).map_err(|_| "cannot tell what a service is made of")?;
    Ok(fastgate_base::hex::encode(Sha256::digest(bytes)))
}

/// Puts the variables of the group's own `env` into `exports`: the ones that a service gives too,
/// because the group's value wins, and the ones that are made from what its services give.
pub(super) fn fill(
    loaded: &Loaded,
    run: &fastgate_workspace::config::Run,
    exports: &mut Env,
) -> Result<(), String> {
    for (name, value) in &mut *exports {
        if let Some(own) = fastgate_base::env::lookup(&run.env, name) {
            own.clone_into(value);
        }
    }
    let texts = run.resource_env.iter().map(|(name, text)| {
        let filled = fastgate_workspace::config::keys::words::expand(text, |inner| {
            let value = match inner {
                PROJECT => loaded.root.to_str().map(str::to_owned),
                _ => exports.get(inner).cloned(),
            };
            value.ok_or_else(|| format!("no service gave `{inner}`, which `{name}` needs"))
        })?;
        Ok((name.clone(), filled))
    });
    let filled = texts.collect::<Result<Vec<_>, String>>()?;
    exports.extend(filled);
    Ok(())
}
