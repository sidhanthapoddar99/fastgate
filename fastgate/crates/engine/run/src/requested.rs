//! Values that no other run on this computer has at the same time, for services, recipes and groups
//! of tests that ask for them.
mod launch;

use fastgate_base::sync::lock;
use fastgate_workspace::config::keys::recipe::Requested;
pub(crate) use launch::{Given, Requests};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// What is asked for, by the variable that gets it.
pub(crate) type Asked = BTreeMap<String, Requested>;

/// The ports that this process gave out. A program takes its port some time after it got it, and
/// until then the computer would give the port to the next one that asks.
static LENT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// One value for each of `asked`. The folders go into `folder`.
pub(crate) fn values(asked: &Asked, folder: &Path) -> Result<BTreeMap<String, String>, String> {
    // Each port stays taken until all are chosen, so none of them is given out twice.
    let mut held = Vec::new();
    let mut given = BTreeMap::new();
    for (name, kind) in asked {
        let value = match kind {
            Requested::Port => loop {
                let (at, port) = port()?;
                held.push(at);
                if lock(&LENT).insert(port.clone()) {
                    break port;
                }
            },
            Requested::Name => draw(*kind, folder)?,
            Requested::Folder => {
                let own = format!("folder-{}", fastgate_base::RunId::generate().as_str());
                draw(*kind, &folder.join(own))?
            }
        };
        given.insert(name.clone(), value);
    }
    Ok(given)
}

/// Deletes the folders that were given out, and lets others have the ports.
pub(crate) fn give_back(asked: &Asked, given: &BTreeMap<String, String>) {
    for (name, kind) in asked {
        let Some(value) = given.get(name) else {
            continue;
        };
        match kind {
            Requested::Port => drop(lock(&LENT).remove(value)),
            Requested::Name => {}
            Requested::Folder => drop(std::fs::remove_dir_all(value)),
        }
    }
}

/// A new value of the kind `asked`. A folder is made at `folder`, and whoever asks deletes it.
pub fn draw(asked: Requested, folder: &Path) -> Result<String, String> {
    match asked {
        Requested::Port => port().map(|(_, port)| port),
        Requested::Name => {
            let id = fastgate_base::RunId::generate();
            Ok(format!("fastgate-{}", id.as_str()))
        }
        Requested::Folder => {
            std::fs::create_dir_all(folder).map_err(|why| {
                format!(
                    "cannot make the folder {} that was asked for: {why}",
                    folder.display()
                )
            })?;
            let path = folder
                .to_str()
                .ok_or("fastgate's folder has a name that is no text")?;
            Ok(path.to_owned())
        }
    }
}

/// A free port, and the socket that holds it.
fn port() -> Result<(TcpListener, String), String> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|at| at.local_addr().map(|own| (at, own.port().to_string())))
        .map_err(|why| format!("this computer gives no free port: {why}"))
}

/// Whether somebody else has the port `port` now, so that a command could not take it.
pub fn taken(port: &str) -> bool {
    let number = port.parse::<u16>();
    number.is_ok_and(|port| TcpListener::bind(("127.0.0.1", port)).is_err())
}

/// Whether something answers at the port `port`.
pub fn answers(port: &str) -> bool {
    let at = port
        .parse::<u16>()
        .map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
    at.is_ok_and(|at| TcpStream::connect_timeout(&at, Duration::from_secs(1)).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_that_ask_get_the_same() {
        let at = tempfile::tempdir().unwrap();
        // The socket stays open, else another program could take the port in between.
        let (_held, port) = port().unwrap();
        let name = draw(Requested::Name, at.path()).unwrap();
        for (asked, one) in [(Requested::Port, port), (Requested::Name, name)] {
            assert_ne!(one, draw(asked, at.path()).unwrap(), "{asked:?}");
            assert_eq!(taken(&one), asked == Requested::Port);
            assert_eq!(answers(&one), asked == Requested::Port);
        }
        let folder = at.path().join("own");
        assert_eq!(
            draw(Requested::Folder, &folder).unwrap(),
            folder.to_str().unwrap()
        );
        assert!(folder.is_dir());
    }
}
