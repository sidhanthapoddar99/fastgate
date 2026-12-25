//! Only the original command and its verified inputs can retire an instance.
mod line;
mod step;
mod written;
use super::super::proof;
use fastgate_base::fs::{claimed::Claimed, dir::Dir, file::FileId};
use fastgate_cache::declared;
use fastgate_workspace::{
    config::{Loaded, keys::resource::Bindings},
    select::Pattern,
};
pub(super) use line::Place;
pub use line::check_programs;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use step::{Env, Step};
use written::Written;

const CHANGED: &str = "stop inputs or program changed. Restore the original files before cleanup";

#[derive(Serialize, Deserialize)]
pub(super) struct Plan {
    root: PathBuf,
    checkout: FileId,
    private: Option<PathBuf>,
    data: (u64, u64),
    globs: Vec<String>,
    names: Vec<PathBuf>,
    inputs: String,
    steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained: Option<(u64, u64)>,
    /// Where the variables stand that a service's commands wrote after this plan was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<Written>,
    /// How long the service lets one of its commands take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit_ms: Option<u64>,
}

type Commands<'a> = Box<dyn Iterator<Item = Result<Command, String>> + 'a>;

fn checkout(root: &Path) -> Result<FileId, String> {
    Dir::open_unlinked(root)
        .and_then(|d| d.id())
        .map_err(|_| "cannot verify resource checkout".into())
}

impl Plan {
    /// Whether these are the commands of a service that end its fresh copies.
    pub(super) fn is_for_copies(&self) -> bool {
        matches!(self.written, Some(Written::Copies))
    }

    /// The end of a command that starts now, when all of them have to be done at `until`.
    pub(super) fn ends(&self, until: Instant) -> Instant {
        let limit = self.limit_ms.map(Duration::from_millis);
        let own = limit.and_then(|limit| Instant::now().checked_add(limit));
        own.map_or(until, |own| own.min(until))
    }

    pub(super) fn pin(
        loaded: &Loaded,
        home: &Path,
        name: &str,
        dir: &Claimed,
        env: &Env,
        vars: &Bindings<'_>,
        (parent, kept): (&Claimed, bool),
    ) -> Result<Self, String> {
        let root = &loaded.root;
        let spec = &loaded.project.resource[name].value;
        let is_service = spec.service.is_some();
        let mut env = env.clone();
        env.insert("TMPDIR".into(), vars.dir.ok_or(CHANGED)?.to_owned());
        let mut names = crate::verdict_cache::resource_names(root, spec, vars);
        names.extend(crate::verdict_cache::ending_files(loaded, name)?);
        let private = crate::resource_command::private_area(root, home);
        if let Some(area) = &private {
            names.retain(|name| !name.starts_with(area));
        }
        let steps = Self::steps((loaded, name), &env, vars, (parent, kept), &mut names)?;
        let mut globs = spec.input_patterns(root);
        // The file of a service says more than what its commands need.
        if is_service {
            names.extend(line::readable(root, &mut globs, private.as_deref()));
            names.retain(|name| line::can_keep(root, name));
        } else {
            let file = loaded.resource_path(name);
            names.push(file.strip_prefix(root).unwrap_or(file).to_owned());
        }
        // An idle service can outlive the checkout edit that invalidated it.
        // Seal the original release inputs before it starts.
        let snapshot = kept.then(|| parent.claim_child("release")).transpose()?;
        let mut plan = Self {
            root: root.clone(),
            checkout: checkout(root)?,
            private,
            data: dir.identity(),
            globs: globs.into_iter().map(|glob| glob.glob).collect(),
            names,
            inputs: String::new(),
            steps,
            retained: snapshot.as_ref().map(Claimed::identity),
            written: Some(Written::of(spec, kept)),
            limit_ms: spec.service.as_ref().and_then(|service| service.limit_ms),
        };
        let sealed = plan.digest(root, snapshot.as_ref().map(Claimed::path));
        plan.inputs = match sealed {
            // More files than can be kept in time. The commands then have only the project.
            Err(_) if is_service => {
                plan.names.clear();
                plan.digest(root, None)?
            }
            sealed => sealed?,
        };
        Ok(plan)
    }

    /// The commands that end the resource. Adds the programs of the checkout to `names`.
    fn steps(
        (loaded, name): (&Loaded, &str),
        env: &Env,
        vars: &Bindings<'_>,
        (parent, kept): (&Claimed, bool),
        names: &mut Vec<PathBuf>,
    ) -> Result<Vec<Step>, String> {
        let root = &loaded.root;
        let spec = &loaded.project.resource[name].value;
        let (commands, copy_stops) = if kept {
            (
                &spec.release.as_ref().ok_or("missing release")?.value,
                spec.stop.as_slice(),
            )
        } else {
            (&spec.stop, &[][..])
        };
        let mut steps = Vec::new();
        // The retained tree also supplies each copy's stop. A checkout
        // tool found through PATH may not be named by an input pattern.
        for cmd in commands.iter().chain(copy_stops) {
            let links = parent.path().join(format!("programs-{}", steps.len()));
            steps.push(match &spec.service {
                Some(_) => Step::line(root, cmd, env, vars, &links)?,
                None => Step::pin(root, cmd, env, vars, (names, &links))?,
            });
        }
        if steps.is_empty() && spec.release.is_none() {
            return Err("missing resource stop command".into());
        }
        let programs = steps.iter().flat_map(|step| step.chain.keys());
        names.extend(programs.filter(|path| path.is_relative()).cloned());
        // Only the copy's own receipt can run its bound stop commands.
        steps.truncate(commands.len());
        Ok(steps)
    }

    /// Whether the folder of its project was deleted, as a worktree is after its work.
    pub(super) fn is_left_behind(&self) -> Option<&Path> {
        let gone = self.written.is_some() && matches!(self.root.try_exists(), Ok(false));
        gone.then_some(&self.root)
    }

    fn digest(&self, root: &Path, copy: Option<&Path>) -> Result<String, String> {
        let patterns: Vec<_> = self
            .globs
            .iter()
            .map(|glob| Pattern::in_file(glob.clone(), &self.root))
            .collect();
        let until = Instant::now() + Duration::from_secs(10);
        let mut names = declared::explicit_inputs(root, &patterns, until, self.private.as_deref())
            .map_err(|_| CHANGED)?;
        names.extend(self.names.iter().cloned());
        let durable = self.retained.is_some() && root == self.root;
        proof::fingerprint(root, names, until, copy.map(|path| (path, durable)))
    }

    /// The files that stay with a running resource: beside its own plan, or for one of its copies in
    /// `generation`.
    fn kept(&self, dir: &Claimed, generation: Option<&Claimed>) -> Result<Option<Claimed>, String> {
        match generation {
            Some(parent) => Claimed::open_private(&parent.path().join("release")).map(Some),
            None => self
                .retained
                .map(|id| Claimed::reopen_claim(&dir.path().join("release"), id))
                .transpose(),
        }
    }

    /// A changed checkout or a damaged retained tree must fail while
    /// the copy is still a staging claim, before any external effect.
    pub(super) fn verify_generation(&self, generation: &Claimed) -> Result<(), String> {
        // The lines of a service need no copy of its files, and `places` says when they get one.
        if self.written.is_some() {
            return Ok(());
        }
        let source = Claimed::open_private(&generation.path().join("release"))?;
        if self.digest(source.path(), None)? != self.inputs {
            return Err(CHANGED.into());
        }
        for step in &self.steps {
            step.replay(&self.root, source.path(), &Env::new())?;
        }
        Ok(())
    }

    /// The commands as they run in `place`. `snapshot` is a new folder for a copy of the files.
    pub(super) fn commands<'a>(
        &'a self,
        place: Place,
        dir: &'a Claimed,
        snapshot: &'a Claimed,
        generation: Option<&'a Claimed>,
    ) -> Result<Commands<'a>, String> {
        let written = match self.written {
            Some(written) => written.read(&dir.path().join("data"))?,
            None => vec![Env::new()],
        };
        let all = written
            .into_iter()
            .flat_map(|env| self.steps.iter().map(move |step| (step, env.clone())));
        if place != Place::Sealed {
            Claimed::reopen_claim(&dir.path().join("data"), self.data)?;
            let kept = (place == Place::Kept).then(|| self.unpacked(dir, snapshot, generation));
            let kept = kept.transpose()?;
            return Ok(Box::new(all.map(move |(step, env)| match &kept {
                Some(folder) => step.in_copy(&self.root, folder, &env),
                None => Ok(step.in_project(&self.root, env)),
            })));
        }
        Ok(Box::new(all.enumerate().map(
            move |(index, (step, env))| {
                if generation.is_none()
                    && self.retained.is_none()
                    && checkout(&self.root)? != self.checkout
                {
                    return Err(CHANGED.into());
                }
                Claimed::reopen_claim(&dir.path().join("data"), self.data)?;
                Claimed::reopen_claim(snapshot.path(), snapshot.identity())?;
                // Reconstruct exactly the checkout files being verified. After
                // this point a changed checkout cannot supply the actual script.
                let digest = if index == 0 {
                    // A warm copy keeps its generation pinned through stop.
                    // Use the files retained for release, but verify them against
                    // the copy's own digest and interpreter chain before launch.
                    let source = self.kept(dir, generation)?;
                    self.digest(
                        source.as_ref().map_or(&self.root, Claimed::path),
                        Some(snapshot.path()),
                    )?
                } else {
                    self.digest(snapshot.path(), None)?
                };
                if digest != self.inputs {
                    return Err(CHANGED.into());
                }
                step.replay(&self.root, snapshot.path(), &env)
            },
        )))
    }
}
