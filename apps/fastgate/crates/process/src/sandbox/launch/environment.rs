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
pub(super) const EXPLICIT_RECORDED: &str = "__explicit_recorded_environment_exec";
const CARRIER: &str = "FASTGATE_INTERNAL_PAYLOAD_VALUE_";

/// Carry target values through the guard without placing them in an argv or giving them control
/// over the guard shell or the helper's own startup.
pub fn explicit_prefix(
    marker: &std::path::Path,
    env: &mut [(String, String)],
) -> io::Result<Vec<String>> {
    prefix(marker, env, EXPLICIT)
}

/// Restore a recorded producer's exact environment before strace, retaining its held stdin.
pub fn explicit_recorded_prefix(
    marker: &std::path::Path,
    env: &mut [(String, String)],
) -> io::Result<Vec<String>> {
    prefix(marker, env, EXPLICIT_RECORDED)
}

fn prefix(
    marker: &std::path::Path,
    env: &mut [(String, String)],
    role: &str,
) -> io::Result<Vec<String>> {
    let helper = std::env::current_exe()?;
    let text = |arg: &OsStr| {
        arg.to_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
    };
    Ok(vec![
        text(helper.as_os_str())?,
        role.into(),
        text(marker.as_os_str())?,
        carry(env)?,
        "--".into(),
    ])
}

pub(super) fn carry(env: &mut [(String, String)]) -> io::Result<String> {
    let names: Vec<_> = env.iter().map(|(name, _)| name.as_str()).collect();
    verify_names(names.iter().copied())?;
    let names = serde_json::to_string(&names)?;
    for (index, (name, _)) in env.iter_mut().enumerate() {
        *name = carrier(index);
    }
    Ok(names)
}

fn carrier(index: usize) -> String {
    format!("{CARRIER}{index}")
}

/// Internal transport names are unavailable to target environments.
pub fn reserved_environment_name(name: &str) -> bool {
    name.starts_with(CARRIER)
}

fn verify_names<'a>(names: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for name in names {
        if reserved_environment_name(name) || !seen.insert(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a target environment name collides with its transport",
            ));
        }
    }
    Ok(())
}

pub(super) fn restore(command: &mut std::process::Command, names: &[String]) -> io::Result<()> {
    verify_names(names.iter().map(String::as_str))?;
    let assignments = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let value = std::env::var_os(carrier(index)).ok_or_else(|| {
                io::Error::other("a target environment value did not reach its helper")
            })?;
            Ok((name, value))
        })
        .collect::<io::Result<Vec<_>>>()?;
    for index in 0..names.len() {
        command.env_remove(carrier(index));
    }
    command.envs(assignments);
    Ok(())
}

pub(super) fn enter(
    mut args: impl Iterator<Item = OsString>,
    replace_input: bool,
) -> std::process::ExitCode {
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
        use std::{os::fd::AsFd, os::unix::process::CommandExt};
        if replace_input {
            let input = super::payload_io::eof_pipe()?;
            crate::sandbox::replace_stdin(input.as_fd())?;
        }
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
    eprintln!("fastgate: the target command could not start: {error}");
    std::process::ExitCode::from(crate::process::scope::REFUSED_EXIT as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_transport_name_is_refused_on_both_sides() {
        let name = carrier(1);
        let mut env = [
            (name.clone(), "target value".to_owned()),
            ("LC_ALL".into(), "C".into()),
        ];
        assert!(carry(&mut env).is_err());
        let mut command = std::process::Command::new("/bin/true");
        assert!(restore(&mut command, &[name, "LC_ALL".into()]).is_err());
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn payload_stdin_is_already_at_eof_with_the_gate_writer_open() {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let (gate, _gate_writer) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
        let payload = super::super::payload_io::eof_pipe().unwrap();
        let mut pipes = [
            PollFd::new(&gate, PollFlags::IN),
            PollFd::new(&payload, PollFlags::IN),
        ];
        assert_eq!(poll(&mut pipes, Some(&Timespec::default())).unwrap(), 1);
        assert!(pipes[0].revents().is_empty());
        assert_eq!(pipes[1].revents(), PollFlags::HUP);
    }
}
