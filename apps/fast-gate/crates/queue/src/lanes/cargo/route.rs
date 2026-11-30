use crate::lanes::RootIdentity;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use rustix::io::{Errno, Result};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The output and profile flags of the precise managed Cargo process. If another tool controls
/// the argv or environment at exec, this route cannot certify warm reuse.
pub struct ManagedCargo {
    pub(super) argv: Vec<OsString>,
    pub(super) cwd: PathBuf,
    pub(super) route: OutputRoute,
    pub(super) manifest: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutputRoute {
    target: PathBuf,
    build: PathBuf,
    profile: String,
}

impl ManagedCargo {
    /// Seal the actual native build or test command. Require both controlling output overrides,
    /// even when the route puts them together. Refuse variants whose placement is ambiguous.
    pub fn from_argv(argv: Vec<OsString>, cwd: PathBuf) -> Result<Self> {
        absolute(&cwd)?;
        let [cargo, verb, args @ ..] = argv.as_slice() else {
            return Err(Errno::INVAL);
        };
        let cargo = Path::new(cargo);
        absolute(cargo)?;
        if cargo.file_name().is_none_or(|name| name != "cargo") {
            return Err(Errno::OPNOTSUPP);
        }
        let default_profile = match verb.to_str() {
            Some("test") => "test",
            Some("build") => "dev",
            _ => return Err(Errno::OPNOTSUPP),
        };
        let (route, manifest) = OutputRoute::parse(args, default_profile)?;
        Ok(Self {
            argv,
            cwd,
            route,
            manifest,
        })
    }
}

#[derive(Default)]
struct Parsed {
    target: Option<PathBuf>,
    build: Option<PathBuf>,
    profile: Option<String>,
    manifest: Option<PathBuf>,
}

impl OutputRoute {
    fn parse(args: &[OsString], default_profile: &str) -> Result<(Self, PathBuf)> {
        let mut parsed = Parsed::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--") => break,
                Some("--target-dir") => once(
                    &mut parsed.target,
                    PathBuf::from(args.next().ok_or(Errno::INVAL)?),
                )?,
                Some("--config") => once(
                    &mut parsed.build,
                    build_path(args.next().and_then(|s| s.to_str()).ok_or(Errno::INVAL)?)?,
                )?,
                Some("--profile") => once(
                    &mut parsed.profile,
                    profile(args.next().and_then(|s| s.to_str()).ok_or(Errno::INVAL)?)?,
                )?,
                Some("--release" | "-r") => once(&mut parsed.profile, "release".into())?,
                Some("--manifest-path") => once(
                    &mut parsed.manifest,
                    PathBuf::from(args.next().ok_or(Errno::INVAL)?),
                )?,
                Some(
                    "-p" | "--package" | "--test" | "--features" | "--message-format" | "--bin"
                    | "--example" | "--jobs" | "-j",
                ) => {
                    args.next().ok_or(Errno::INVAL)?;
                }
                Some(
                    "--locked"
                    | "--offline"
                    | "--frozen"
                    | "--lib"
                    | "--bins"
                    | "--tests"
                    | "--examples"
                    | "--workspace"
                    | "--all-targets"
                    | "--no-default-features"
                    | "--all-features"
                    | "--no-fail-fast"
                    | "--no-run"
                    | "--doc"
                    | "--quiet"
                    | "-q"
                    | "--verbose"
                    | "-v",
                ) => {}
                _ => return Err(Errno::OPNOTSUPP),
            }
        }
        let target = parsed.target.ok_or(Errno::OPNOTSUPP)?;
        let build = parsed.build.ok_or(Errno::OPNOTSUPP)?;
        absolute(&target)?;
        if target != build && (target.starts_with(&build) || build.starts_with(&target)) {
            return Err(Errno::OPNOTSUPP);
        }
        Ok((
            Self {
                target,
                build,
                profile: parsed.profile.unwrap_or_else(|| default_profile.into()),
            },
            parsed.manifest.unwrap_or_else(|| "Cargo.toml".into()),
        ))
    }

    pub fn open(&self) -> Result<[(OwnedFd, RootIdentity); 2]> {
        Ok([open_root(&self.target)?, open_root(&self.build)?])
    }
}

fn once<T>(slot: &mut Option<T>, value: T) -> Result<()> {
    if slot.is_some() {
        return Err(Errno::INVAL);
    }
    *slot = Some(value);
    Ok(())
}

fn profile(value: &str) -> Result<String> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(Errno::INVAL);
    }
    Ok(value.into())
}

fn build_path(value: &str) -> Result<PathBuf> {
    let quoted = value
        .strip_prefix("build.build-dir=\"")
        .and_then(|s| s.strip_suffix('"'))
        .ok_or(Errno::OPNOTSUPP)?;
    if quoted
        .bytes()
        .any(|b| b.is_ascii_control() || matches!(b, b'"' | b'\\' | b'{' | b'}'))
    {
        return Err(Errno::OPNOTSUPP);
    }
    let path = PathBuf::from(quoted);
    absolute(&path)?;
    Ok(path)
}

fn absolute(path: &Path) -> Result<()> {
    let normalized: PathBuf = path.components().collect();
    if !path.is_absolute()
        || path == Path::new("/")
        || path
            .components()
            .any(|component| component == Component::ParentDir)
        || path.as_os_str() != normalized.as_os_str()
    {
        return Err(Errno::INVAL);
    }
    Ok(())
}

fn open_root(path: &Path) -> Result<(OwnedFd, RootIdentity)> {
    let fd = fs::openat2(
        fs::CWD,
        path,
        OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::RDONLY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let identity = RootIdentity::durable(&fd)?;
    Ok((fd, identity))
}
