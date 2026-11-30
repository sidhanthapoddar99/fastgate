use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    ffi::OsString,
    io::{self, Read, Write},
};

const MAX_BYTES: usize = 128 * 1024;
pub(super) type Variables = BTreeMap<OsString, OsString>;

pub(super) struct Environment(Vec<u8>);

impl Environment {
    pub(super) fn encode(values: &Variables) -> io::Result<Self> {
        if values.iter().any(|(name, value)| {
            let name = name.as_encoded_bytes();
            name.is_empty()
                || name.contains(&b'=')
                || name.contains(&0)
                || value.as_encoded_bytes().contains(&0)
        }) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // The same ordered pairs are sent to exec and fingerprinted for the cache.
        let pairs: Vec<_> = values.iter().collect();
        let bytes = serde_json::to_vec(&pairs).map_err(|_| io::ErrorKind::InvalidData)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(bytes))
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }

    pub(super) fn write(&self, mut socket: impl Write) -> io::Result<()> {
        socket.write_all(&(self.0.len() as u32).to_le_bytes())?;
        socket.write_all(&self.0)
    }
}

pub(super) fn read(mut socket: impl Read) -> io::Result<Variables> {
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    socket.read_exact(&mut bytes)?;
    let pairs: Vec<(OsString, OsString)> =
        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    let count = pairs.len();
    let values: Variables = pairs.into_iter().collect();
    if values.len() != count {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(values)
}

pub(super) const EXPLICIT: &str = "__explicit_environment_exec";

/// Carry target values through the guard without placing them in an argv or giving them control
/// over the guard shell or the helper's own startup.
pub fn explicit_prefix(
    marker: &std::path::Path,
    env: &mut [(String, String)],
) -> io::Result<Vec<String>> {
    let helper = std::env::current_exe()?;
    let text = |arg: &OsStr| {
        arg.to_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
    };
    Ok(vec![
        text(helper.as_os_str())?,
        EXPLICIT.into(),
        text(marker.as_os_str())?,
        carry(env)?,
        "--".into(),
    ])
}

pub(super) fn carry(env: &mut [(String, String)]) -> io::Result<String> {
    let names = serde_json::to_string(&env.iter().map(|(name, _)| name).collect::<Vec<_>>())?;
    for (index, (name, _)) in env.iter_mut().enumerate() {
        *name = carrier(index);
    }
    Ok(names)
}

fn carrier(index: usize) -> String {
    format!("FASTGATE_PAYLOAD_VALUE_{index}")
}

pub(super) fn restore(command: &mut std::process::Command, names: &[String]) -> io::Result<()> {
    for (index, name) in names.iter().enumerate() {
        let key = carrier(index);
        let value = std::env::var_os(&key).ok_or_else(|| {
            io::Error::other("a target environment value did not reach its helper")
        })?;
        command.env_remove(key).env(name, value);
    }
    Ok(())
}

pub(super) fn enter(mut args: impl Iterator<Item = OsString>) -> std::process::ExitCode {
    let marker = args.next();
    let error = (|| -> io::Result<()> {
        let names = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let names: Vec<String> =
            serde_json::from_str(names.to_str().ok_or(io::ErrorKind::InvalidInput)?)?;
        if args.next().as_deref() != Some(OsStr::new("--")) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let mut command = std::process::Command::new(program);
        command.env_clear().args(args);
        restore(&mut command, &names)?;
        use std::os::unix::process::CommandExt;
        Err(command.exec())
    })()
    .expect_err("a successful exec cannot return");
    if let Some(marker) = marker {
        use rustix::fs::{self, Mode, OFlags};
        let _ = fs::open(
            marker,
            OFlags::WRONLY | OFlags::TRUNC | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        );
    }
    eprintln!("fast-gate: the target command could not start: {error}");
    std::process::ExitCode::from(crate::process::scope::REFUSED_EXIT as u8)
}
