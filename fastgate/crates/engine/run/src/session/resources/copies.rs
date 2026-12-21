//! Copy outputs are private until the last readiness command projects
//! the ordered batch into the consuming command's environment.
use fastgate_base::{fs::claimed::Claimed, process::Identity};
use std::{collections::BTreeMap, process::Command};

type Env = BTreeMap<String, String>;

pub(super) struct Copies<'a> {
    total: u32,
    owner: Identity,
    stage: Option<&'a Claimed>,
    rows: Vec<Env>,
    test: &'a mut Env,
    pub(super) answer: std::cell::OnceCell<Result<Option<String>, String>>,
    pub(super) shared: Option<String>,
    pub(super) warm: Option<(String, String)>,
    pub(super) seed: std::cell::OnceCell<Option<String>>,
}

impl<'a> Copies<'a> {
    pub(super) fn new(
        total: u32,
        stage: Option<&'a Claimed>,
        test: &'a mut Env,
    ) -> Result<Self, String> {
        Ok(Self {
            total,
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
        execute: impl FnOnce(&Command) -> Result<(), String>,
    ) -> Result<&mut Env, String> {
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
    execute: impl FnOnce(&Command) -> Result<(), String>,
) -> Result<(), String> {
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
