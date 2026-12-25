//! What the commands of a copy are told, and where the values that they give go.
use super::fault::Result;
use fastgate_base::process::Identity;
use std::{collections::BTreeMap, process::Command};

type Env = BTreeMap<String, String>;

pub(super) struct Copies<'a> {
    pub(super) label: Option<&'a str>,
    owner: Identity,
    test: &'a mut Env,
    pub(super) shared: Option<String>,
    /// Whether the copy uses a service that stays between runs.
    pub(super) warm: bool,
}

impl<'a> Copies<'a> {
    pub(super) fn new(test: &'a mut Env) -> std::result::Result<Self, String> {
        Ok(Self {
            label: None,
            test,
            owner: Identity::this().map_err(|_| "cannot identify resource owner")?,
            warm: false,
            shared: None,
        })
    }

    pub(super) fn attach(&mut self, locked: Option<super::warm::Locked<'_>>) {
        if let Some(service) = locked {
            self.shared = service.shared;
            self.warm = true;
        }
    }

    pub(super) fn begin(&mut self, env: &mut Env) {
        if let Some(label) = self.label {
            env.insert("FASTGATE_CASE".into(), label.to_owned());
        }
        env.insert("FASTGATE_OWNER_PID".into(), self.owner.pid.to_string());
        env.insert(
            "FASTGATE_OWNER_BIRTH".into(),
            self.owner.birth.number().to_string(),
        );
    }

    pub(super) fn run(
        &mut self,
        child: &Command,
        execute: impl FnOnce(&Command) -> Result<()>,
    ) -> Result<&mut Env> {
        execute(child)?;
        Ok(self.test)
    }
}
