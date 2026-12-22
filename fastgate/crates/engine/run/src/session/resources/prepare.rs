//! Build file seeds privately. Only a fully copied generation with current
//! inputs and identity can be published for the next worker.
mod cache;
use super::{ResourceFault, proof, worker::Worker};
use crate::{
    machine::WorkCheck,
    resource_command::{Lookup, command, private_area, program},
    verdict_cache::ask_managers,
};
use fastgate_base::fs::claimed::Claimed;
use fastgate_cache::declared;
use fastgate_workspace::config::keys::resource::{Bindings, ResourceDef};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

type Env = BTreeMap<String, String>;

impl Worker<'_> {
    pub(super) fn prepare(
        &self,
        spec: &ResourceDef,
        env: &Env,
        identity: Option<&str>,
        check: &WorkCheck,
        evidence: &std::cell::OnceCell<Option<String>>,
    ) -> Result<Option<String>, ResourceFault> {
        if spec.prepare.is_empty() {
            return Ok(None);
        }
        let mut seed = self.dir.claim_child("prepared")?;
        // A builder without reproducible evidence can still build for this worker.
        let key = evidence.get_or_init(|| self.seed_key(spec, env, identity).unwrap_or(None));
        let cache = key
            .as_deref()
            .map(|k| {
                cache::Slot::lock(self.grant.home(), k, self.until, || {
                    self.proceed().map(drop)
                })
            })
            .transpose()?;
        self.remaining()?;
        let hit = match &cache {
            Some(slot) => slot.restore(&mut seed, || self.proceed().map(drop))?,
            None => false,
        };
        let path = seed.path().to_str().ok_or("invalid prepared path")?;
        if !hit {
            self.build_seed(spec, env, identity, &seed, check)?;
        }
        if let Some(slot) = cache {
            if hit && !slot.waited {
                return Ok(Some(path.to_owned()));
            }
            let pending = if hit {
                None
            } else {
                slot.stage(&seed, || self.proceed().map(drop))?
            };
            if identity != self.answer(spec, None, env, check)?.as_deref()
                || &self.seed_key(spec, env, identity)? != key
            {
                return Err("resource inputs or identity changed during preparation".into());
            }
            self.remaining()?;
            if let Some(seal) = pending {
                slot.publish(seal)?;
            }
        } else {
            cache::files::transfer("", &seed, None, || self.proceed().map(drop))?;
        }
        Ok(Some(path.to_owned()))
    }

    fn build_seed(
        &self,
        spec: &ResourceDef,
        env: &Env,
        identity: Option<&str>,
        seed: &Claimed,
        check: &WorkCheck,
    ) -> Result<(), ResourceFault> {
        let root = fastgate_base::fs::dir::Dir::open_unlinked(seed.path())
            .map_err(|_| "cannot pin preparation root")?;
        let mode = root
            .file()
            .metadata()
            .map_err(|_| "cannot inspect preparation root")?
            .permissions();
        let vars = Bindings {
            prepared: seed.path().to_str(),
            identity,
            ..spec.bindings()
        };
        for cmd in &spec.prepare {
            let tool = program(self.root, cmd, env, &vars)?;
            let child = command(self.root, cmd, &tool, env, &vars)?;
            self.execute(cmd, &child, &**check)?;
        }
        // Keep the top directory private and writable, and preserve the
        // builder's permissions below it on both cold and restored copies.
        if root
            .file()
            .metadata()
            .map_err(|_| "cannot check preparation root")?
            .permissions()
            != mode
        {
            root.file()
                .set_permissions(mode)
                .map_err(|_| "cannot restore preparation root mode")?;
        }
        Claimed::reopen_claim(seed.path(), seed.identity())?;
        Ok(())
    }

    pub(super) fn seed_key(
        &self,
        spec: &ResourceDef,
        env: &Env,
        identity: Option<&str>,
    ) -> Result<Option<String>, String> {
        if spec.cache.is_some() || (spec.identity.is_some() && identity.is_none()) {
            return Ok(None);
        }
        let Some(scope) = self.grant.repository(self.root) else {
            return Ok(None);
        };
        let vars = Bindings {
            identity,
            ..spec.bindings()
        };
        let (mut names, moving) = crate::verdict_cache::preparation_inputs(self.root, spec, &vars);
        if moving && identity.is_none() {
            return Ok(None);
        }
        let mut tools = BTreeMap::new();
        let stops = spec.release.iter().flat_map(|_| &spec.stop);
        for step in spec.generation_commands().chain(stops) {
            let (discovery, chains) = self.tool_chains(step, env, &vars)?;
            discovery?;
            for chain in chains.into_values() {
                tools.extend(chain?);
            }
        }
        names.extend(tools.keys().filter(|p| p.is_relative()).cloned());
        names.push(
            self.file
                .strip_prefix(self.root)
                .unwrap_or(self.file)
                .to_owned(),
        );
        let inputs = self.seed_inputs(spec, names)?;
        let stable = crate::verdict_cache::portable_settings(self.root, env, &[]);
        let data = serde_json::to_vec(&(
            "prepared/2",
            scope,
            self.grant.project(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            stable,
            spec,
            identity,
            tools,
            inputs,
        ))
        .map_err(|_| "invalid preparation evidence")?;
        Ok(Some(fastgate_base::hex::encode(Sha256::digest(data))))
    }

    pub(super) fn seed_inputs(
        &self,
        spec: &ResourceDef,
        names: Vec<std::path::PathBuf>,
    ) -> Result<String, String> {
        let private = private_area(self.root, self.grant.home());
        let patterns = spec.input_patterns(self.root);
        let mut paths =
            declared::explicit_inputs(self.root, &patterns, self.until, private.as_deref())
                .map_err(|e| e.0)?;
        paths.extend(names);
        proof::fingerprint(self.root, paths, self.until, None)
    }

    /// Keep the evidence for each executable separate. A seed requires
    /// every chain, but a run-local service can record individual misses.
    pub(super) fn tool_chains(
        &self,
        step: &fastgate_workspace::config::keys::resource::ResourceCommand,
        env: &Env,
        vars: &Bindings<'_>,
    ) -> Result<Chains, String> {
        let lookup = Lookup::new(step, env, vars)?;
        let search = lookup
            .env
            .get("PATH")
            .ok_or("missing resource tool search path")?
            .as_ref();
        let ask = ask_managers(self.root, &lookup.env);
        let which = lookup.which(&ask);
        let words = crate::resource_command::evidence_words(step, vars);
        // The direct program remains known even when its inner command
        // is opaque. Only a live handoff can rely on partial evidence.
        let mut commands = std::collections::BTreeSet::from([step.run.value[0].clone()]);
        let discovery = crate::verdict_cache::inner_tools(self.root, search, &words)
            .map(|inner| commands.extend(inner));
        Ok((
            discovery,
            commands
                .into_iter()
                .map(|name| {
                    let mut look = proof::Look::default();
                    let chain = look
                        .add(self.root, &name, search, &which)
                        .map(|_| look.tools)
                        .map_err(|why| proof::untold(step, &name, &why));
                    (name, chain)
                })
                .collect(),
        ))
    }
}

type Chains = (
    Result<(), String>,
    BTreeMap<String, Result<proof::Tools, String>>,
);
