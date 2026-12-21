//! Build file seeds privately. Only a fully copied generation with current
//! inputs and identity can be published for the next worker.
mod cache;
use super::{proof, worker::Worker};
use crate::{
    machine::WorkCheck,
    resource_command::{command, private_area, program},
};
use fastgate_base::fs::claimed::Claimed;
use fastgate_cache::declared;
use fastgate_workspace::{
    config::keys::resource::{Bindings, ResourceDef},
    select::Pattern,
};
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
    ) -> Result<Option<String>, String> {
        if spec.prepare.is_empty() {
            return Ok(None);
        }
        let mut seed = self.dir.claim_child("prepared")?;
        // A builder without reproducible evidence can still build for this worker.
        let key = self.seed_key(spec, env, identity).unwrap_or(None);
        let cache = key
            .as_deref()
            .map(|k| {
                cache::Slot::lock(self.grant.home(), k, self.until, || {
                    self.remaining().map(drop)
                })
            })
            .transpose()?;
        self.remaining()?;
        let hit = match &cache {
            Some(slot) => slot.restore(&mut seed, || self.remaining().map(drop))?,
            None => false,
        };
        let path = seed.path().to_str().ok_or("invalid prepared path")?;
        if hit {
            return Ok(Some(path.to_owned()));
        }
        self.build_seed(spec, env, identity, path, check)?;
        Claimed::reopen_claim(seed.path(), seed.identity())?;
        if let Some(slot) = cache {
            let pending = slot.stage(&seed, || self.remaining().map(drop))?;
            if identity != self.answer(spec, None, env, check)?.as_deref()
                || self.seed_key(spec, env, identity)? != key
            {
                return Err("resource inputs or identity changed during preparation".into());
            }
            self.remaining()?;
            if let Some(seal) = pending {
                slot.publish(seal)?;
            }
        } else {
            cache::files::transfer("", &seed, None, || self.remaining().map(drop))?;
        }
        Ok(Some(path.to_owned()))
    }

    fn build_seed(
        &self,
        spec: &ResourceDef,
        env: &Env,
        identity: Option<&str>,
        path: &str,
        check: &WorkCheck,
    ) -> Result<(), String> {
        let vars = Bindings {
            prepared: Some(path),
            identity,
            ..Default::default()
        };
        for cmd in &spec.prepare {
            let tool = program(self.root, cmd, env, &vars)?;
            let child = command(self.root, cmd, &tool, env, &vars)?;
            self.execute(cmd, &child, &**check)?;
        }
        Ok(())
    }

    fn seed_key(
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
            ..Default::default()
        };
        let (mut names, moving) = crate::verdict_cache::preparation_inputs(self.root, spec, &vars);
        if moving && identity.is_none() {
            return Ok(None);
        }
        let tools = self.seed_tools(spec, env, &vars)?;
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

    fn seed_inputs(
        &self,
        spec: &ResourceDef,
        names: Vec<std::path::PathBuf>,
    ) -> Result<String, String> {
        let private = private_area(self.root, self.grant.home());
        let patterns: Vec<_> = spec
            .inputs
            .iter()
            .map(|s| Pattern::in_file(s.value.clone(), self.root))
            .collect();
        let mut paths =
            declared::explicit_inputs(self.root, &patterns, self.until, private.as_deref())
                .map_err(|e| e.0)?;
        paths.extend(names);
        proof::fingerprint(self.root, paths, self.until, None)
    }

    fn seed_tools(
        &self,
        spec: &ResourceDef,
        env: &Env,
        vars: &Bindings<'_>,
    ) -> Result<proof::Tools, String> {
        let mut tools = BTreeMap::new();
        for step in spec.identity.iter().chain(&spec.prepare) {
            let mut effective = env.clone();
            if let Some(path) = step.env.get("PATH") {
                effective.insert("PATH".into(), vars.expand(&path.value)?);
            }
            let search = effective
                .get("PATH")
                .ok_or("missing resource tool search path")?;
            let words = crate::resource_command::evidence_words(step, vars);
            let mut commands =
                crate::verdict_cache::inner_tools(self.root, search.as_ref(), &words)?;
            commands.insert(program(self.root, step, &effective, vars)?);
            for tool in commands {
                tools.extend(proof::chain(self.root, &tool, &effective)?);
            }
        }
        Ok(tools)
    }
}
