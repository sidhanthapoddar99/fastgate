//! Copy outputs are private until the last readiness command projects
//! the ordered batch into the consuming command's environment.
use super::fault::Result;
use fastgate_base::{fs::claimed::Claimed, process::Identity};
use std::{collections::BTreeMap, process::Command};

/// The copies of a pool that `planned` funds, for a suite on `threads` threads: one for each worker
/// and one for their controller, which counts no thread.
pub fn copies_on(planned: u32, threads: u32) -> u32 {
    planned.min(threads.saturating_add(1))
}

/// A fixed batch needs a thread for each process. A funded pytest pool
/// gives the controller its own memory but counts only worker threads.
/// It takes a copy for each thread the target got, and never less than its smallest number.
pub(super) fn launch_count(
    loaded: &fastgate_workspace::config::Loaded,
    grant: &dyn super::ResourceGrant,
    t: &super::In<'_>,
    req: &super::Request<'_>,
) -> Result<u32> {
    use fastgate_workspace::config::RunKind;
    let threads = |copies| crate::width::width_beside(&t.run.kind, copies).min(t.share.width());
    let (count, needed, threads) = if let Some((min, max)) = loaded.copy_range(t.run) {
        let n = grant
            .pool_copies(t.name)
            .filter(|n| (min..=max).contains(n))
            .ok_or("missing or inconsistent resource pool grant")?;
        let threads = threads(1);
        let n = copies_on(n, threads).max(min);
        (n, n - 1, threads)
    } else {
        let count = loaded.copy_width(t.run);
        (count, count, threads(count))
    };
    if count > 1
        && matches!(t.run.kind, RunKind::Suite(_))
        && (t.filter.is_some() || t.run.left_out().next().is_some())
    {
        return Err("pytest-xdist requires the full test selection".into());
    }
    if needed > threads {
        return Err(
            format!("{count} copies require at least {needed} threads, granted {threads}").into(),
        );
    }
    match t.unfunded(req, needed) {
        Some(why) => Err(why.into()),
        None => Ok(count),
    }
}

type Env = BTreeMap<String, String>;

pub(super) struct Copies<'a> {
    total: u32,
    pub(super) label: Option<&'a str>,
    owner: Identity,
    stage: Option<&'a Claimed>,
    rows: Vec<Env>,
    test: &'a mut Env,
    pub(super) answer: std::cell::OnceCell<Result<Option<String>>>,
    pub(super) shared: Option<String>,
    pub(super) warm: Option<(String, String)>,
    pub(super) seed: std::cell::OnceCell<Option<String>>,
}

impl<'a> Copies<'a> {
    pub(super) fn new(
        total: u32,
        stage: Option<&'a Claimed>,
        test: &'a mut Env,
    ) -> std::result::Result<Self, String> {
        Ok(Self {
            total,
            label: None,
            stage,
            test,
            rows: Vec::new(),
            owner: Identity::this().map_err(|_| "cannot identify resource owner")?,
            answer: Default::default(),
            seed: Default::default(),
            warm: None,
            shared: None,
        })
    }

    pub(super) fn attach(&mut self, locked: Option<super::warm::Locked<'_>>) {
        if let Some(service) = locked {
            let _ = self.answer.set(Ok(service.identity));
            self.shared = service.shared;
            self.warm = Some((service.pin.generation.to_string(), service.prepared));
        }
    }

    pub(super) fn begin(&mut self, env: &mut Env) {
        if let Some(label) = self.label {
            env.insert("FASTGATE_CASE".into(), label.to_owned());
        }
        env.insert("FASTGATE_COPY".into(), self.rows.len().to_string());
        env.insert("FASTGATE_COPIES".into(), self.total.to_string());
        env.insert("FASTGATE_OWNER_PID".into(), self.owner.pid.to_string());
        env.insert(
            "FASTGATE_OWNER_BIRTH".into(),
            self.owner.birth.number().to_string(),
        );
        if self.total > 1 {
            self.rows.push(Env::new());
        }
    }

    /// A client may print a single credential from a combined output.
    /// Keep its mask even though the individual row is never exported.
    pub(super) fn secrets(&self) -> impl Iterator<Item = String> {
        let pairs = self
            .rows
            .iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v.as_str()));
        fastgate_base::secret::values(pairs)
            .into_iter()
            .map(str::to_owned)
    }

    pub(super) fn run(
        &mut self,
        child: Command,
        last: bool,
        execute: impl FnOnce(&Command) -> Result<()>,
    ) -> Result<&mut Env> {
        if self.rows.len() == self.total as usize && last {
            let dir = self.stage.ok_or("missing copy staging folder")?;
            manifest(dir, &self.rows, child, execute)?;
            return Ok(self.test);
        }
        execute(&child)?;
        Ok(self.rows.last_mut().unwrap_or(self.test))
    }
}

fn manifest(
    dir: &Claimed,
    rows: &[Env],
    mut child: Command,
    execute: impl FnOnce(&Command) -> Result<()>,
) -> Result<()> {
    use std::io::Write;
    let name = fastgate_base::RunId::generate();
    let file = dir.new_file(name.as_str())?;
    let result = (|| {
        let mut writer = std::io::BufWriter::new(&file);
        serde_json::to_writer(&mut writer, rows).map_err(|_| "cannot write copy manifest")?;
        writer.flush().map_err(|_| "cannot finish copy manifest")?;
        let original = file
            .metadata()
            .map_err(|_| "cannot inspect copy manifest")?
            .permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        file.set_permissions(locked)
            .map_err(|_| "cannot protect copy manifest")?;
        child.env("FASTGATE_MANIFEST", dir.path().join(name.as_str()));
        let result = execute(&child);
        // Windows cannot unlink a read-only file. Restore the original
        // permissions through the same handle, even if the path moved.
        file.set_permissions(original)
            .map_err(|_| "cannot release copy manifest")?;
        result
    })();
    drop(file);
    dir.remove(name.as_str())?;
    result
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
