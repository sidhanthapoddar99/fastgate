//! A funded command keeps the lane writer's source view through hit or verified retirement.

use super::source::Files;
use fast_gate_cache::Unkeyable;
use fast_gate_home::{CacheShare, Home, ProjectId};
use fast_gate_queue::{
    RunId,
    lanes::{
        BuildKey, Generation, LaneJournal, LanePins, LanePool, LaneStatus, Mirror, MountIntent,
        PublishedSource, SourceGrant, SourceIntent,
    },
    model::Registration,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    num::{NonZeroU16, NonZeroU64},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
    time::Instant,
};

pub(super) const SHM: NonZeroU64 = NonZeroU64::new(1 << 20).unwrap();

pub(super) struct Lane {
    pins: LanePins,
    generation: Generation,
    registration: Registration,
    mirror: Mirror,
    source: PublishedSource,
}

impl Lane {
    pub(super) fn prepare(
        home: &Home,
        project: &ProjectId,
        registration: &Registration,
        files: &Files,
        bytes: NonZeroU64,
        deadline: Instant,
    ) -> Result<Self, Unkeyable> {
        let (parent, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(|_| unbound())?;
        let parent = parent.join("command-source");
        private(&parent)?;
        let control = parent.join("control");
        private(&control)?;
        let policy = Sha256::digest(b"fast-gate protected command checkout semantics v2").into();
        let lane = LanePool::new(project.clone(), NonZeroU16::MIN)
            .choose(BuildKey(policy), &[LaneStatus::Empty])
            .map_err(|_| unbound())?
            .ok_or_else(unbound)?
            .lane;
        let identity = MountIntent::plan(&control)
            .map_err(|_| unbound())?
            .parent_identity();
        LaneJournal::open(&control, identity, &lane)
            .and_then(|mut log| log.recover())
            .map_err(|_| unbound())?;
        let mut pins =
            LanePins::open(lane, RunId::generate(), &control, identity).map_err(|_| unbound())?;
        let generation = pins
            .begin_write(registration.clone())
            .map_err(|_| unbound())?;
        let dir = File::open(&parent).map_err(|_| unbound())?;
        let mut mirror = Mirror::create(
            &mut pins,
            (&generation, registration),
            &dir,
            OsStr::new("source"),
        )
        .map_err(|_| unbound())?;
        let snapshot = files.snapshot()?;
        mirror
            .prepare(&generation, &snapshot)
            .map_err(|_| unbound())?;
        ready(deadline)?;
        let mount = MountIntent::plan(&parent).map_err(|_| unbound())?;
        pins.expect_source(
            &generation,
            registration,
            SourceIntent {
                manifest: snapshot.manifest().digest(),
                policy,
                logical_root: files.root().to_owned(),
            },
        )
        .map_err(|_| unbound())?;
        let source = mirror
            .publish(
                &mut pins,
                (&generation, registration),
                &mount,
                files.root(),
                policy,
                bytes,
            )
            .map_err(|_| unbound())?;
        Ok(Self {
            pins,
            generation,
            registration: registration.clone(),
            mirror,
            source,
        })
    }

    pub(super) fn claim(&self, deadline: Instant) -> Result<SourceGrant<'_>, Unkeyable> {
        ready(deadline)?;
        self.source
            .claim_before(&self.pins, &self.registration, deadline)
            .map_err(|_| unbound())
    }

    pub(super) fn retire(mut self) -> Result<(), Unkeyable> {
        self.pins
            .discard_writer(&self.generation, &self.registration)
            .map_err(|_| unbound())?;
        self.pins
            .begin_retirement(&self.generation)
            .map_err(|_| unbound())?;
        self.source.retire(&mut self.pins).map_err(|_| unbound())?;
        self.mirror
            .evict(&mut self.pins, &self.generation)
            .map_err(|_| unbound())?;
        self.pins
            .finish_retirement(&self.generation)
            .map_err(|_| unbound())
    }
}

fn ready(deadline: Instant) -> Result<(), Unkeyable> {
    fast_gate_observe::probe::remaining(deadline)
        .map(|_| ())
        .map_err(|_| unbound())
}

pub(super) fn static_executable(
    grant: &SourceGrant<'_>,
    program: &Path,
    deadline: Instant,
) -> bool {
    let Ok(mount) = grant.mount_request_before(SHM, deadline) else {
        return false;
    };
    let path = mount.provider().join(program);
    fast_gate_observe::probe::within(deadline, move || {
        let mut header = [0; 20];
        cfg!(target_arch = "x86_64")
            && File::open(&path)
                .and_then(|mut file| file.read_exact(&mut header))
                .is_ok()
            && header.starts_with(b"\x7fELF\x02\x01")
            && header[18..20] == [62, 0]
            && fast_gate_observe::executable_interpreter(&path)
                .is_ok_and(|interpreter| interpreter.is_none())
    })
    .unwrap_or(false)
}

fn private(path: &Path) -> Result<(), Unkeyable> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(path).map_err(|_| unbound())?;
            if meta.is_dir()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o077 == 0
            {
                Ok(())
            } else {
                Err(unbound())
            }
        }
        Err(_) => Err(unbound()),
    }
}

fn unbound() -> Unkeyable {
    Unkeyable("the protected command source lane was unavailable".into())
}
