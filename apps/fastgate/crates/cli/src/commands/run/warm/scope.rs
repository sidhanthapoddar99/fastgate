//! Fund one independently retiring tool scope and compare its result.

use super::super::ordinary_cache;
use super::{Tool, credit::Action, gradle, identity::Inputs, mypy, server};
use fastgate_config::Loaded;
use fastgate_home::{Area, Home, ProjectId};
use fastgate_queue::model::LockMode;
use fastgate_queue::{Ask, Class, Launch, Priority, Queue, Request, RunId, Wait};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

mod evidence;
mod result;

pub(super) use evidence::{Earn, Evidence};
pub(super) use result::ComparisonResult;
use result::{comparison, disabled, finish_comparison, record_agreement};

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
        project: &ProjectId,
        started: io::Result<String>,
        verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
    ) -> ComparisonResult {
        self.compare_with(home, project, started, None, verify)
    }

    pub(super) fn compare_with(
        &self,
        home: &Home,
        project: &ProjectId,
        started: io::Result<String>,
        credit: Option<Earn<'_>>,
        verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
    ) -> ComparisonResult {
        comparison((|| {
            let marker = self.marker(home, project)?;
            if disabled(&marker)? {
                return Ok(ComparisonResult::Disabled);
            }
            let identity = started?;
            let action = if let Some(Earn { evidence, .. }) = credit {
                evidence.verify(self)?;
                Action::Compare(&evidence.key)
            } else {
                self.verify_identity(&identity)?;
                Action::Shadow
            };
            let mut client = self.connect(home, project, &identity, action)?;
            let checked = client.result()?;
            if let Some(Earn { evidence, .. }) = credit {
                evidence.verify(self)?;
            } else {
                self.verify_identity(&identity)?;
            }
            finish_comparison(&marker, client, checked, credit, verify)
        })())
    }

    pub(super) fn try_credited(
        &self,
        home: &Home,
        project: &ProjectId,
        evidence: &Evidence,
        verify_pass: impl FnOnce(&server::Checked, &[u8]) -> io::Result<bool>,
    ) -> io::Result<Attempt> {
        let marker = self.marker(home, project)?;
        if disabled(&marker)? {
            return Ok(Attempt::Cold(None));
        }
        let generation = fastgate_cache::maintenance::reset_generation(&marker)?;
        let mut client = match self.connect(
            home,
            project,
            &evidence.identity,
            Action::Use(&evidence.key),
        ) {
            Ok(client) if client.offer.is_some() => client,
            Ok(_) => return Ok(Attempt::Cold(None)),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                return Ok(Attempt::Cold(None));
            }
            Err(error) => return Err(error),
        };
        let checked = client.result()?;
        let offer = client.offer.take().expect("qualified offer");
        evidence.verify(self)?;
        if disabled(&marker)?
            || fastgate_cache::maintenance::reset_generation(&marker)? != generation
        {
            return Ok(Attempt::Cold(None));
        }
        if !verify_pass(&checked, &offer.proof)? {
            let _ = client.finish(false);
            return Ok(Attempt::Cold(Some(checked)));
        }
        client.finish(true)?;
        Ok(Attempt::Pass(ComparisonResult::Used {
            warm_ms: checked.wall_ms,
            scope: offer.generation,
            agreements: offer.count,
        }))
    }

    pub(super) fn after_fallback(
        &self,
        home: &Home,
        project: &ProjectId,
        evidence: &Evidence,
        checked: &server::Checked,
        verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
    ) -> ComparisonResult {
        comparison((|| {
            evidence.verify(self)?;
            let agreed = verify(checked)?;
            record_agreement(&self.marker(home, project)?, agreed)?;
            Ok(if agreed {
                ComparisonResult::Agreed {
                    warm_ms: checked.wall_ms,
                }
            } else {
                ComparisonResult::Disagreed {
                    warm_ms: checked.wall_ms,
                }
            })
        })())
    }

    fn marker(&self, home: &Home, project: &ProjectId) -> io::Result<PathBuf> {
        let (root, _) = home
            .project_dir(Area::Cache, project)
            .map_err(io::Error::other)?;
        Ok(root.join(format!("{}-disabled", self.tool.label())))
    }

    fn connect(
        &self,
        home: &Home,
        project: &ProjectId,
        identity: &str,
        action: Action<'_>,
    ) -> io::Result<server::Client> {
        // The first cold application can upgrade the ledger between preparing and comparing.
        let (queue, _) = crate::commands::queue::open_for(home)
            .map_err(|_| io::Error::other("the warm scope could not verify its queue"))?;
        let key = format!(
            "fastgate-{}-{}",
            self.tool.label(),
            socket_key(
                queue.store.root(),
                project,
                fastgate_cache::maintenance::reset_generation(&self.marker(home, project)?)?
                    .as_deref(),
            )
        );
        let client = match server::Client::connect(&key, identity, self.timeout, action) {
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionRefused
                    && !matches!(action, Action::Use(_)) =>
            {
                self.start(&queue, project, &key, identity)?;
                server::Client::await_ready(&key, identity, self.timeout, action)?
            }
            result => result?,
        };
        if let Some(offer) = &client.offer {
            let run = RunId::new(&offer.generation).map_err(io::Error::other)?;
            if !queue
                .owns_tool_peer(&run, client.pid, project.as_str(), &self.tool.label(), &key)
                .map_err(io::Error::other)?
            {
                return Err(io::Error::other(
                    "the warm server's scope could not be verified",
                ));
            }
        }
        Ok(client)
    }

    fn environment(&self) -> BTreeMap<std::ffi::OsString, std::ffi::OsString> {
        let mut environment: BTreeMap<_, _> = ordinary_cache::ambient_environment().collect();
        environment.extend(
            self.env
                .into_iter()
                .flatten()
                .map(|(key, value)| (key.into(), value.into())),
        );
        environment
    }

    pub(super) fn identity(&self) -> io::Result<String> {
        let environment = self.environment();
        let env = |key: &str| environment.get(std::ffi::OsStr::new(key)).cloned();
        let mut inputs = Inputs::default();
        inputs.field(self.cwd);
        let version = crate::version::read().ok_or_else(|| {
            io::Error::other("could not identify the warm server product version")
        })?;
        inputs.field(version);
        inputs.field("warm-credit-v1");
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
        if !queue.scopes || !fastgate_queue::scope::available() {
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
            expected_ms: None,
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

pub(super) enum Attempt {
    Cold(Option<server::Checked>),
    Pass(ComparisonResult),
}

fn socket_key(queue: &Path, project: &ProjectId, reset: Option<&[u8]>) -> String {
    let mut inputs = Inputs::default();
    inputs.field(queue);
    inputs.field(project.as_str());
    if let Some(reset) = reset {
        inputs.field(OsStr::from_bytes(reset));
    }
    inputs.finish()
}
