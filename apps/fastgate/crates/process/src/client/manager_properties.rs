//! Bounded unit property reads over a reused, authenticated user bus connection.

use crate::io_pool::IoPool;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::collections::HashMap;
use std::fmt::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;
use tokio::{net::UnixStream, runtime, sync::OnceCell, time};
use zbus::{Connection, connection::Builder, wire::OwnedVariant};

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const MANAGER: &str = "org.freedesktop.systemd1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
static CLIENT_PATHS: IoPool = IoPool::new("fastgate-systemctl-path");

struct Client {
    runtime: runtime::Runtime,
    manager: OnceCell<Manager>,
}

struct Manager {
    bus: Connection,
    owner: String,
}

/// A failed read can fall back to the original client within the same absolute deadline.
/// A custom client on PATH still receives the original invocation.
pub(super) fn read(cmd: &Command, unit: &str, names: &[&str], end: Instant) -> Option<String> {
    if !names.iter().all(|name| supported(name)) || runtime::Handle::try_current().is_ok() {
        return None;
    }
    let now = Instant::now();
    let cutoff = now + end.checked_duration_since(now)? / 2;
    let user = rustix::process::geteuid().as_raw();
    let runtime_dir = Path::new("/run/user").join(user.to_string());
    if !default_client(cmd, &runtime_dir, cutoff) {
        return None;
    }
    let client = CLIENT.get_or_init(Client::new).as_ref()?;
    let fields = client.runtime.block_on(async {
        time::timeout_at(cutoff.into(), async {
            let manager = client
                .manager
                .get_or_try_init(|| async { Manager::connect(&runtime_dir, user).await.ok_or(()) })
                .await
                .ok()?;
            manager.read(unit, names).await
        })
        .await
        .ok()
        .flatten()
    })?;
    (Instant::now() < cutoff).then_some(fields)
}

impl Client {
    fn new() -> Option<Self> {
        Some(Self {
            runtime: runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .ok()?,
            manager: OnceCell::new(),
        })
    }
}

impl Manager {
    async fn connect(dir: &Path, uid: u32) -> Option<Self> {
        let manager = UnixStream::connect(dir.join("systemd/private"))
            .await
            .ok()?;
        let peer = manager.peer_cred().ok()?;
        let pid = Pid::from_raw(peer.pid()?)?;
        if peer.uid() != uid {
            return None;
        }
        let pin = pidfd_open(pid, PidfdFlags::empty()).ok()?;

        let socket = UnixStream::connect(dir.join("bus")).await.ok()?;
        if socket.peer_cred().ok()?.uid() != uid {
            return None;
        }
        let bus = Builder::unix_stream(socket.into_std().ok()?)
            .build()
            .await
            .ok()?;
        let owner = manager_owner(&bus, pid.as_raw_pid().try_into().ok()?).await?;
        let mut peers = [
            PollFd::new(&pin, PollFlags::IN),
            PollFd::new(&manager, PollFlags::HUP),
        ];
        (poll(&mut peers, Some(&Timespec::default())).ok()? == 0).then_some(Self { bus, owner })
    }

    async fn read(&self, unit: &str, names: &[&str]) -> Option<String> {
        let path = unit_path(unit);
        let response = self
            .bus
            .call_method(
                Some(self.owner.as_str()),
                path.as_str(),
                Some(PROPERTIES),
                "GetAll",
                &("",),
            )
            .await
            .ok()?;
        let mut properties: HashMap<String, OwnedVariant> = response.body().deserialize().ok()?;
        let mut fields = String::new();
        for name in names {
            let value = render(name, properties.remove(*name)?)?;
            if fields.len() + name.len() + value.len() + 2 > super::MAX_OUTPUT {
                return None;
            }
            writeln!(fields, "{name}={value}").ok()?;
        }
        Some(fields)
    }
}

async fn manager_owner(bus: &Connection, pid: u32) -> Option<String> {
    let owner: String = bus
        .call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &(MANAGER,))
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    if !owner.starts_with(':') {
        return None;
    }
    let actual_pid: u32 = bus
        .call_method(
            Some(BUS),
            BUS_PATH,
            Some(BUS),
            "GetConnectionUnixProcessID",
            &(&owner,),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    // Address subsequent reads to the manager connection's unique name.
    (actual_pid == pid).then_some(owner)
}

fn default_client(cmd: &Command, runtime: &Path, cutoff: Instant) -> bool {
    if cmd.get_program() != "systemctl"
        || env(cmd, "XDG_RUNTIME_DIR").as_deref().map(Path::new) != Some(runtime)
    {
        return false;
    }
    env(cmd, "PATH").is_some_and(|path| {
        CLIENT_PATHS
            .run(cutoff, move || {
                Ok(std::env::split_paths(&path)
                    .map(|dir| dir.join("systemctl"))
                    .find(|path| executable(path))
                    .and_then(|path| path.canonicalize().ok())
                    .is_some_and(|path| path == Path::new("/usr/bin/systemctl")))
            })
            .unwrap_or(false)
    })
}

fn env(cmd: &Command, name: &str) -> Option<std::ffi::OsString> {
    cmd.get_envs().find(|(key, _)| *key == name).map_or_else(
        || std::env::var_os(name),
        |(_, value)| value.map(ToOwned::to_owned),
    )
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn supported(name: &str) -> bool {
    matches!(
        name,
        "LoadState"
            | "ActiveState"
            | "Description"
            | "ControlGroup"
            | "ControlGroupId"
            | "InvocationID"
            | "Result"
            | "OOMPolicy"
    )
}

fn render(name: &str, value: OwnedVariant) -> Option<String> {
    match name {
        "ControlGroupId" => Some(u64::try_from(value).ok()?.to_string()),
        "InvocationID" => {
            let id = <Vec<u8>>::try_from(value).ok()?;
            if id.is_empty() {
                return Some(String::new());
            }
            if id.len() != 16 {
                return None;
            }
            if id.iter().all(|byte| *byte == 0) {
                return Some(String::new());
            }
            Some(id.iter().map(|byte| format!("{byte:02x}")).collect())
        }
        _ => {
            let text = String::try_from(value).ok()?;
            (!text.contains(['\n', '\r'])).then_some(text)
        }
    }
}

fn unit_path(unit: &str) -> String {
    let mut path = String::from("/org/freedesktop/systemd1/unit/");
    for (position, byte) in unit.bytes().enumerate() {
        if byte.is_ascii_alphabetic() || (position != 0 && byte.is_ascii_digit()) {
            path.push(char::from(byte));
        } else {
            let _ = write!(path, "_{byte:02x}");
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Capture, default_deadline, property, run_until};
    use zbus::wire::Variant;

    #[test]
    fn encodes_literal_names_and_keeps_identity_fields_unambiguous() {
        assert_eq!(
            unit_path("-.slice"),
            "/org/freedesktop/systemd1/unit/_2d_2eslice"
        );
        assert_eq!(
            unit_path("1_.scope"),
            "/org/freedesktop/systemd1/unit/_31_5f_2escope"
        );
        assert_eq!(
            render("ControlGroupId", Variant::U64(42).try_into().unwrap()).as_deref(),
            Some("42")
        );
        assert!(
            render(
                "Description",
                Variant::new("text\nInvocationID=other").try_into().unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn authenticated_properties_match_systemctl_on_the_live_manager() {
        if std::env::var("FASTGATE_GUARD").as_deref() == Ok("off") {
            return;
        }
        let unit = "-.slice";
        let mut names = vec![
            "LoadState",
            "ActiveState",
            "Description",
            "ControlGroup",
            "InvocationID",
        ];
        let mut systemctl = Command::new("systemctl");
        let end = default_deadline();
        systemctl.args(["--user", "show"]);
        for name in names.iter().chain([&"ControlGroupId"]) {
            systemctl.args(["-p", name]);
        }
        let (status, output) = run_until(systemctl.args(["--", unit]), Capture::Stdout, end)
            .expect("bounded legacy property read");
        assert!(status.success());
        let expected = String::from_utf8(output).unwrap();
        if property(&expected, "ControlGroupId").is_some() {
            names.push("ControlGroupId");
        }
        let actual = read(&Command::new("systemctl"), unit, &names, end)
            .expect("bounded authenticated property read");
        for name in names {
            assert_eq!(property(&actual, name), property(&expected, name), "{name}");
        }
    }
}
