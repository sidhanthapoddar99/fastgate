//! Gives a service to one borrower: the whole run, or one group of tests that wants it fresh.
use super::{Told, Values, definition, service_content};
use crate::{
    machine::WorkCheck,
    session::resources::{cleanup::Intent, fault::Result, warm::Locked, worker::Worker},
};
use fastgate_workspace::config::{Loaded, keys::resource::ResourceDef};
use std::{collections::BTreeMap, path::Path};

impl Worker<'_> {
    /// Refreshes the service once and puts what it exports into `exports`. One that lives for this
    /// run only is started first.
    pub(in crate::session::resources) fn serve(
        &mut self,
        (loaded, name): (&Loaded, &str),
        intent: Option<Intent<'_>>,
        locked: Option<&Locked<'_>>,
        given: super::Env,
        exports: &mut BTreeMap<String, String>,
        check: &WorkCheck,
    ) -> Result<String> {
        self.remaining()?;
        let service = definition(loaded, name)?;
        let spec: &ResourceDef = &loaded.project.resource[name].value;
        let mut values = match locked {
            Some(locked) => Values::read(Path::new(&locked.prepared))?,
            None => Values::draw(service, self.dir, given)?,
        };
        let mut told = Told::new(loaded, name, &values)?;
        if let Some(intent) = intent {
            self.capture.recovery_scope()?;
            let held = intent.register(None, self.dir, &told.env, &told.bindings(self.dir))?;
            self.held.push(held);
        }
        if locked.is_none() {
            values.said = self.begin(&spec.prepare, &told, check)?;
            told = Told::new(loaded, name, &values)?;
            self.there(spec, (service, &values), &told, true, check)?;
        }
        let made = self.fresh(spec, service, &told, (1, false), check)?;
        let written = made.into_iter().next().unwrap_or_default().written;
        if locked.is_none() {
            values.said.extend(written.clone());
            values.write(self.dir)?;
        }
        for (name, value) in told.exports(service, &written)? {
            if exports
                .keys()
                .any(|known| known.eq_ignore_ascii_case(&name))
            {
                return Err(format!("two services of one group give the tests `{name}`").into());
            }
            exports.insert(name, value);
        }
        Ok(service_content(loaded, name, self.grant.home())?)
    }
}
