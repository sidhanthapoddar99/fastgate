//! Bind endpoints only to an actual command. Neither its preparation nor
//! a lookup can observe a running container or a disposable port.
use super::{
    Request, StopReason, faulted,
    target::{In, Leaf, Outcome},
};
use crate::{TargetStatus, command::CommandRunner, verdict_cache::Run};
use fastgate_base::fs::inspect::Identity;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_resources::{
    Bundle, Entry, Instance, Journal, Owner, Runtime, cleanup::Engine, docker::Image,
};
use fastgate_workspace::config::{Loaded, RunKind, keys::resource::ResourceDef};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub trait ResourceGrant: Journal + Sync {
    fn owner(&self, engine: &str) -> Result<Owner, String>;
    fn cancelled(&self) -> bool;
}

pub(super) struct Services<'a> {
    loaded: &'a Loaded,
    grant: &'a dyn ResourceGrant,
    engine: Engine,
    images: BTreeMap<String, Image>,
    until: Instant,
}

impl Runtime for Services<'_> {
    fn create(&self, entry: &mut Entry) -> Result<Instance, String> {
        let (spec, image) = self.spec(entry);
        let variables = spec
            .container_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.value.as_str()));
        let command = spec
            .command
            .as_ref()
            .map_or(&[][..], |c| c.value.as_slice());
        self.engine.create(
            entry,
            image,
            spec.port.value,
            variables,
            command,
            self.until,
        )
    }
    fn start(&self, entry: &Entry) -> Result<u16, String> {
        let (spec, image) = self.spec(entry);
        let health = &spec.health.value;
        let limit = health
            .timeout
            .as_ref()
            .map(|v| fastgate_base::duration::parse(&v.value))
            .transpose()?
            .unwrap_or(Duration::from_secs(30));
        let until = Instant::now()
            .checked_add(limit)
            .ok_or("health deadline overflow")?
            .min(self.until);
        self.engine.start(
            entry,
            image,
            spec.port.value,
            health.http.as_deref(),
            until,
            &|| self.grant.cancelled(),
        )
    }
    fn retire(&self, entry: &mut Entry, journal: &dyn Journal) -> Result<(), String> {
        self.engine.retire(entry, journal)
    }
}

impl Services<'_> {
    fn spec(&self, entry: &Entry) -> (&ResourceDef, &Image) {
        let spec = &self.loaded.project.resource[&entry.name].value;
        (spec, &self.images[&spec.image.value])
    }
    fn running(&self, bundle: &Bundle<'_>) -> Result<(), String> {
        for entry in bundle.entries() {
            let (spec, image) = self.spec(entry);
            if self.engine.mapping(entry, image, spec.port.value)? != bundle.ports()[&entry.name] {
                return Err("resource mapping changed during execution".into());
            }
        }
        Ok(())
    }
    fn bind(&self, t: &In<'_>, bundle: &Bundle<'_>) -> fastgate_workspace::config::Run {
        let mut run = t.run.clone();
        run.timeout = self.until.saturating_duration_since(Instant::now());
        for (name, port) in bundle.ports() {
            for (key, template) in &self.loaded.project.resource[name].value.env {
                let text = template
                    .value
                    .replace("{host}", "127.0.0.1")
                    .replace("{port}", &port.to_string())
                    .replace("{endpoint}", &format!("127.0.0.1:{port}"));
                run.env.insert(key.clone(), text);
            }
        }
        run
    }
}

fn diagnostic(t: &In<'_>, why: String) -> Diagnostic {
    Diagnostic::error(
        &CANNOT_START,
        format!(
            "target {} needs resources {}: {why}",
            t.name,
            t.run.resources.join(", ")
        ),
    )
}

pub(super) fn blocked(t: &In<'_>, why: String) -> Leaf {
    Leaf::blocked(faulted(
        t.name,
        t.dir.path().join(format!("{}.log", t.name)),
        diagnostic(t, why),
    ))
}

/// Only actual command misses reach the engine. A filtered command that
/// will report no match still belongs to the command runner.
pub(super) fn prepare<'a>(
    req: &'a Request<'_>,
    t: &In<'_>,
    cache: Option<&mut Run<'_>>,
) -> Result<Option<Services<'a>>, String> {
    if t.run.resources.is_empty() {
        return Ok(None);
    }
    if !matches!(t.run.kind, RunKind::Command { .. }) || !fastgate_resources::docker::supported() {
        return Err("only a command with local Linux Docker can use a container".into());
    }
    if t.filter
        .is_some_and(|f| !f.matches(&CommandRunner::whole(t.name)))
    {
        return Ok(None);
    }
    let (loaded, grant) = req
        .languages
        .resources
        .ok_or("resource grant unavailable")?;
    let until = Instant::now()
        .checked_add(t.run.timeout)
        .ok_or("target deadline overflow")?;
    let engine = Engine::connect()?;
    grant.owner(engine.identity())?;
    if grant.cancelled() {
        return Err("resource acquisition cancelled".into());
    }
    let images = resolve((req, loaded), t, &engine, cache, until)?;
    Ok(Some(Services {
        loaded,
        grant,
        engine,
        images,
        until,
    }))
}

pub(super) fn launch(
    t: &In<'_>,
    services: Option<Services<'_>>,
    execute: impl FnOnce(&In<'_>) -> Leaf,
) -> Leaf {
    let Some(services) = services else {
        return execute(t);
    };
    let result = acquire(t, &services, execute);
    match result {
        Ok((mut leaf, cleanup)) => {
            if let Err(why) = cleanup {
                leaf.report.diagnostics.push(diagnostic(t, why));
                leaf.report.status = TargetStatus::NotRun;
                leaf.outcome = Outcome::Failed(StopReason::CouldNotRun);
            }
            leaf
        }
        Err(why) => blocked(t, why),
    }
}

fn acquire(
    t: &In<'_>,
    services: &Services<'_>,
    execute: impl FnOnce(&In<'_>) -> Leaf,
) -> Result<(Leaf, Result<(), String>), String> {
    let grant = services.grant;
    let owner = grant.owner(services.engine.identity())?;
    let bundle = Bundle::acquire(
        &owner,
        services,
        grant,
        &t.run.resources,
        services.loaded.container_memory(),
        || grant.cancelled() || Instant::now() >= services.until,
    )?;
    let bound = services.bind(t, &bundle);
    let leaf = execute(&In { run: &bound, ..*t });
    let live = services.running(&bundle);
    let cleanup = bundle.close(leaf.retired);
    Ok((leaf, cleanup.and(live)))
}

fn resolve(
    (req, loaded): (&Request<'_>, &Loaded),
    t: &In<'_>,
    engine: &Engine,
    cache: Option<&mut Run<'_>>,
    until: Instant,
) -> Result<BTreeMap<String, Image>, String> {
    let requested: BTreeSet<_> = t
        .run
        .resources
        .iter()
        .map(|name| loaded.project.resource[name].value.image.value.as_str())
        .collect();
    let path = engine.client();
    let stamp = || {
        std::fs::metadata(path)
            .and_then(|meta| Identity::from_path(path, &meta))
            .map_err(|_| "cannot verify Docker client")
    };
    let before = stamp()?;
    let (images, pulled) = engine.resolve(
        &requested,
        until,
        cache.as_deref().is_none_or(|c| !c.inspected(t.name)),
    )?;
    if stamp()? != before {
        return Err("Docker client changed during launch".into());
    }
    if let Some(cache) = cache {
        if pulled
            && !cache.auditing()
            && req.prepared.is_none()
            && let Some(env) = super::keyed_environment(
                req.config,
                req.languages,
                req.root,
                (t.name, t.run),
                t.environment(req),
            )
        {
            cache.after_pull(t.name, env);
        }
        cache.verify_container_launch(t.name, &(path.to_owned(), before), &images)?;
    }
    Ok(images)
}
