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

impl super::Batch<'_> {
    pub(super) fn check_bindings(
        &self,
        name: &str,
        run: &fastgate_workspace::config::Run,
        workers: &super::Workers,
    ) -> std::result::Result<(), String> {
        if let Some(db) = run.database.as_ref() {
            let database = self
                .loaded
                .project
                .database
                .get(db)
                .ok_or("missing database binding")?;
            let urls = self
                .loaded
                .project
                .target
                .get(name)
                .and_then(|def| def.value.worker_urls_env.as_ref());
            if workers.exports.iter().any(|(key, value)| {
                broker_conflict(
                    key,
                    value,
                    &database.value.env,
                    urls.map(|v| v.value.as_str()),
                )
            }) {
                return Err("resource output collides with a database binding".into());
            }
        }
        Ok(())
    }
}

fn broker_conflict(
    key: &str,
    value: &str,
    env: &std::collections::BTreeMap<String, String>,
    urls: Option<&str>,
) -> bool {
    fastgate_base::env::leads_to_database(&key.to_ascii_uppercase(), value)
        || env.keys().any(|k| key.eq_ignore_ascii_case(k))
        || urls.is_some_and(|k| key.eq_ignore_ascii_case(k))
}

#[test]
fn resource_exports_cannot_override_broker_settings() {
    let env = [("DB_PATH".into(), "owned".into())].into();
    for key in ["DATABASE_URL", "pgservicefile", "db_path", "WORKER_URLS"] {
        assert!(broker_conflict(key, "other", &env, Some("worker_urls")));
    }
    assert!(broker_conflict("OTHER", "host=elsewhere", &env, None));
    assert!(broker_conflict("OTHER", "postgresql://outside", &env, None));
    assert!(!broker_conflict(
        "MAIL_PORT",
        "1234",
        &env,
        Some("worker_urls")
    ));
}
