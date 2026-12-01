//! Fund one independently retiring tool scope and compare its result.

use super::{Tool, gradle, identity::Inputs, mypy, server};
use fast_gate_config::Loaded;
use fast_gate_home::{Area, Home, ProjectId};
use fast_gate_queue::model::LockMode;
use fast_gate_queue::{Ask, Class, Launch, Priority, Queue, Request, RunId, Wait};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

pub(super) struct Execution<'a> {
    pub(super) loaded: &'a Loaded,
    pub(super) cwd: &'a Path,
    pub(super) env: Option<&'a BTreeMap<String, String>>,
    pub(super) tool: Tool,
    pub(super) argv: &'a [String],
    pub(super) timeout: Duration,
    pub(super) width: u32,
    pub(super) native: Option<mypy::Native<'a>>,
}

impl Execution<'_> {
    pub(super) fn compare(
        &self,
        home: &Home,
        queue: &Queue,
        project: &ProjectId,
        started: io::Result<String>,
        verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
    ) -> ComparisonResult {
        let result = (|| {
            let (root, _) = home
                .project_dir(Area::Cache, project)
                .map_err(io::Error::other)?;
            let marker = root.join(format!("{}-disabled", self.tool.label()));
            if disabled(&marker)? {
                return Ok(ComparisonResult::Disabled);
            }
            let key = format!(
                "fast-gate-{}-{}",
                self.tool.label(),
                socket_key(queue.store.root(), project)
            );
            let identity = started?;
            self.verify_identity(&identity)?;
            let mut client = match server::Client::connect(&key, &identity, self.timeout) {
                Ok(client) => client,
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    self.start(queue, project, &key, &identity)?;
                    server::Client::await_ready(&key, &identity, self.timeout)?
                }
                Err(error) => return Err(error),
            };
            let checked = client.result()?;
            self.verify_identity(&identity)?;
            finish_comparison(&marker, client, checked, verify)
        })();
        result.unwrap_or_else(|error: io::Error| ComparisonResult::Unavailable {
            why: error.to_string(),
        })
    }

    pub(super) fn identity(&self) -> io::Result<String> {
        let mut environment: BTreeMap<_, _> =
            super::super::ordinary_cache::ambient_environment().collect();
        environment.extend(
            self.env
                .into_iter()
                .flatten()
                .map(|(key, value)| (key.into(), value.into())),
        );
        let env = |key: &str| environment.get(std::ffi::OsStr::new(key)).cloned();
        let mut inputs = Inputs::default();
        inputs.field(self.cwd);
        inputs.field(env!("CARGO_PKG_VERSION"));
        inputs.field(self.width.to_string());
        inputs.field(self.timeout.as_nanos().to_string());
        inputs.field(self.argv.len().to_string());
        for arg in self.argv {
            inputs.field(arg);
        }
        for (name, value) in &environment {
            inputs.field(name);
            inputs.field(value);
        }
        match self.tool {
            Tool::Gradle => {
                let enabled = gradle::evidence(self.cwd, self.argv, env, &mut inputs)?;
                inputs.field(if enabled {
                    "config-cache:on"
                } else {
                    "config-cache:unchanged"
                });
            }
            Tool::Pytest | Tool::Dmypy => {
                inputs.program(self.cwd, &self.argv[0], env("PATH").as_deref())?;
            }
        }
        if let Some(native) = &self.native {
            native.evidence(&mut inputs, &self.loaded.root, self.cwd)?;
        }
        Ok(inputs.finish())
    }

    fn verify_identity(&self, wanted: &str) -> io::Result<()> {
        if self.identity()? == wanted {
            Ok(())
        } else {
            Err(io::Error::other(
                "the warm tool inputs changed during comparison",
            ))
        }
    }

    fn start(
        &self,
        queue: &Queue,
        project: &ProjectId,
        key: &str,
        identity: &str,
    ) -> io::Result<()> {
        if !queue.scopes || !fast_gate_queue::scope::available() {
            return Err(io::Error::other(
                "a verified user systemd scope is required",
            ));
        }
        let (cap, checkout_cap) =
            crate::commands::queue::project::caps(queue, self.loaded, &mut Vec::new())
                .map_err(|_| io::Error::other("the project budget could not be read"))?;
        let worktree = crate::commands::queue::project::checkout_root(self.loaded)
            .map_err(|_| io::Error::other("the checkout could not be identified"))?;
        let (width, memory) = match self.tool {
            Tool::Gradle => (self.width, 4 << 30),
            Tool::Pytest | Tool::Dmypy => (1, 1 << 30),
        };
        let request = Request {
            run: RunId::generate(),
            project: project.as_str().to_owned(),
            worktree,
            target: self.tool.label(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: width,
                threads_max: width,
                memory,
                temp: None,
                slots: Default::default(),
                locks: [(key.to_owned(), LockMode::Exclusive)].into(),
                alone: false,
            },
            cap,
            checkout_cap,
        };
        let mut lease = queue
            .admit(request, Wait::No, &mut |_| {})
            .map_err(io::Error::other)?;
        let timeout = self.timeout.as_millis().to_string();
        let mut argv = vec![
            std::env::current_exe()?.into_os_string(),
            server::NAME.into(),
            key.into(),
            identity.into(),
            timeout.into(),
            self.tool.name().into(),
        ];
        argv.extend(self.argv.iter().map(Into::into));
        let launch = lease
            .launch_tool(&argv, |command| {
                command
                    .current_dir(self.cwd)
                    .envs(self.env.into_iter().flatten())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0);
            })
            .map_err(io::Error::other)?;
        match launch {
            Launch::Started(started) => {
                std::thread::spawn(move || {
                    let _lease = lease;
                    let _ = started.wait();
                });
                Ok(())
            }
            Launch::Cancelled => Err(io::Error::other("the warm scope was cancelled")),
        }
    }
}

fn socket_key(queue: &Path, project: &ProjectId) -> String {
    let mut inputs = Inputs::default();
    inputs.field(queue);
    inputs.field(project.as_str());
    inputs.finish()
}

fn finish_comparison(
    marker: &Path,
    client: server::Client,
    checked: server::Checked,
    verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
) -> io::Result<ComparisonResult> {
    let agreed = verify(&checked)?;
    let warm_ms = checked.wall_ms;
    record_agreement(marker, agreed)?;
    if agreed {
        client.finish(true)?;
        Ok(ComparisonResult::Agreed { warm_ms })
    } else {
        let _ = client.finish(false);
        Ok(ComparisonResult::Disagreed { warm_ms })
    }
}

fn disabled(marker: &Path) -> io::Result<bool> {
    match marker.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn record_agreement(marker: &Path, agreed: bool) -> io::Result<()> {
    if !agreed {
        let result = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(marker);
        if let Err(error) = result
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub(super) enum ComparisonResult {
    Agreed { warm_ms: u64 },
    Disagreed { warm_ms: u64 },
    Disabled,
    Unavailable { why: String },
}

impl ComparisonResult {
    pub(super) fn summary(&self) -> String {
        match self {
            Self::Agreed { warm_ms } => format!("agreed with cold in {warm_ms} ms"),
            Self::Disagreed { warm_ms } => format!("disabled after disagreement in {warm_ms} ms"),
            Self::Disabled => "disabled after an earlier disagreement".into(),
            Self::Unavailable { why } => why.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_disagreement_disables_the_tool_across_invocations() {
        let folder = tempfile::tempdir().unwrap();
        let marker = folder.path().join("disabled");
        super::record_agreement(&marker, true).unwrap();
        assert!(!super::disabled(&marker).unwrap());
        super::record_agreement(&marker, false).unwrap();
        assert!(super::disabled(&marker).unwrap());
    }
}
