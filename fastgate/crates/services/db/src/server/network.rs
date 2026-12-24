//! Whether a project's table lets its server listen on the machine's own network, where Docker
//! forwards nothing between a case and PostgreSQL.

use super::Spec;

/// The settings that say where the server listens or whom it lets in. One that a project sets
/// stays the project's, so its server keeps a published port.
const WAYS_IN: [&str; 5] = [
    "listen_addresses",
    "port",
    "unix_socket_directories",
    "hba_file",
    "config_file",
];

impl Spec {
    /// Whether the server may share the machine's network: nothing of the project reaches it
    /// through its container, and the project sets neither where it listens nor whom it lets in.
    /// The engine still has to have that network.
    pub(crate) fn may_share_network(&self) -> bool {
        cfg!(target_os = "linux")
            && !self.container_named
            && !self.initdb_args.iter().any(|arg| sets_sign_in(arg))
            && !self.settings.iter().any(|setting| sets_way_in(setting))
    }
}

/// Whether an entry of `initdb-args` chooses how the server signs its users in: `--auth`,
/// `--auth-host`, `--auth-local` or a short `-A`, which can stand behind others, as in `-kA`.
/// An entry can hold several arguments, because the image splits them at spaces.
fn sets_sign_in(entry: &str) -> bool {
    entry.split_whitespace().any(|arg| {
        arg.starts_with("--au")
            || arg
                .strip_prefix('-')
                .is_some_and(|short| !short.starts_with('-') && short.contains('A'))
    })
}

/// Whether `setting`, `name=value`, is one of [`WAYS_IN`], as PostgreSQL reads its name.
fn sets_way_in(setting: &str) -> bool {
    let name = setting.split('=').next().unwrap_or_default();
    let name = name.trim().to_ascii_lowercase().replace('-', "_");
    WAYS_IN.contains(&&*name)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn spec(initdb_args: &[&str], settings: &[&str]) -> Spec {
        let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
        Spec {
            image: "postgres:19".into(),
            initdb_args: owned(initdb_args),
            settings: owned(settings),
            container_named: false,
            shards: 1,
            max_connections: 100,
            memory: "1g".into(),
            tmpfs: "1g".into(),
        }
    }

    #[test]
    fn a_project_that_says_who_reaches_its_server_keeps_a_published_port() {
        let quiet = spec(
            &["--no-data-checksums", "--locale=C.UTF-8", "-k"],
            &["work_mem=5MB", "log_hostname=on", "port_of_call.name=1"],
        );
        assert!(quiet.may_share_network());
        let named = Spec {
            container_named: true,
            ..quiet
        };
        assert!(!named.may_share_network(), "`{{container}}`");
        for args in [
            "--auth=trust",
            "--auth-host=md5",
            "--auth-local=peer",
            "-A",
            "-Atrust",
            "-kA trust",
            "-k --auth trust",
        ] {
            assert!(!spec(&[args], &[]).may_share_network(), "{args}");
        }
        for setting in [
            "listen_addresses=*",
            "Listen-Addresses = '0.0.0.0'",
            "port=5433",
            "unix_socket_directories=@open",
            "hba_file=/etc/pg_hba.conf",
            "config_file=/etc/postgresql.conf",
        ] {
            assert!(!spec(&[], &[setting]).may_share_network(), "{setting}");
        }
    }

    /// The network joins the server's identity, so a project that names its server's container
    /// never meets a server without a published port. A published one is what it always was, so a
    /// server of an older fastgate is still this project's.
    #[test]
    fn servers_of_the_two_networks_are_never_one() {
        let shared = spec(&[], &[]);
        let published = Spec {
            container_named: true,
            ..shared.clone()
        };
        let id = |spec: &Spec| crate::server::identity(spec, "sha256:1", 0);
        assert_ne!(id(&shared).as_str(), id(&published).as_str());
        let layout = published.layout();
        assert!(layout.iter().all(|word| !word.contains("network")));
        assert_eq!(shared.layout()[..layout.len()], layout);
    }
}
