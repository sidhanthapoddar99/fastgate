//! Fund one independently retiring tool scope and compare its result.

use super::{Tool, server};
use fast_gate_config::Loaded;
use fast_gate_home::{Area, Home, ProjectId};
use fast_gate_queue::model::LockMode;
use fast_gate_queue::{Ask, Class, Launch, Priority, Queue, Request, RunId, Wait};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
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
}

impl Execution<'_> {
    pub(super) fn compare(
        &self,
        home: &Home,
        queue: &Queue,
        project: &ProjectId,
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
                digest([
                    queue.store.root().as_os_str().as_encoded_bytes(),
                    project.as_str().as_bytes(),
                ])
            );
            let identity = self.identity();
            let mut client = match server::Client::connect(&key, &identity, self.timeout) {
                Ok(client) => client,
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    self.start(queue, project, &key, &identity)?;
                    server::Client::await_ready(&key, &identity, self.timeout)?
                }
                Err(error) => return Err(error),
            };
            let checked = client.result()?;
            let agreed = verify(&checked)?;
            record_agreement(&marker, agreed)?;
            client.finish(agreed)?;
            Ok(if agreed {
                ComparisonResult::Agreed {
                    warm_ms: checked.wall_ms,
                }
            } else {
                ComparisonResult::Disagreed {
                    warm_ms: checked.wall_ms,
                }
            })
        })();
        result.unwrap_or_else(|error: io::Error| ComparisonResult::Unavailable {
            why: error.to_string(),
        })
    }

    fn identity(&self) -> String {
        let mut environment: std::collections::BTreeMap<_, _> =
            super::super::ordinary_cache::ambient_environment().collect();
        environment.extend(
            self.env
                .into_iter()
                .flatten()
                .map(|(key, value)| (key.into(), value.into())),
        );
        let width = self.width.to_le_bytes();
        let timeout = self.timeout.as_millis().to_le_bytes();
        let mut inputs = vec![
            self.cwd.as_os_str().as_encoded_bytes(),
            env!("CARGO_PKG_VERSION").as_bytes(),
            width.as_slice(),
            timeout.as_slice(),
        ];
        inputs.extend(self.argv.iter().map(|arg| arg.as_bytes()));
        for (name, value) in &environment {
            inputs.extend([name.as_encoded_bytes(), value.as_encoded_bytes()]);
        }
        digest(inputs)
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

fn digest<'a>(fields: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update(field.len().to_le_bytes());
        hash.update(field);
    }
    let mut output = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(output, "{byte:02x}").expect("writing to a string");
    }
    output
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
