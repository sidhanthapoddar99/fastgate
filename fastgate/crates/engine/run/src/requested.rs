//! Values that no other run on this computer has at the same time, for services, recipes and groups
//! of tests that ask for them.
use fastgate_workspace::config::keys::recipe::Requested;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

/// A new value of the kind `asked`. A folder is made at `folder`, and whoever asks deletes it.
pub fn draw(asked: Requested, folder: &Path) -> Result<String, String> {
    match asked {
        Requested::Port => port(),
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

fn port() -> Result<String, String> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|socket| socket.local_addr())
        .map(|at| at.port().to_string())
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
        for asked in [Requested::Port, Requested::Name] {
            let one = draw(asked, at.path()).unwrap();
            let port = TcpListener::bind(format!("127.0.0.1:{one}")).ok();
            assert_eq!(port.is_some(), asked == Requested::Port);
            assert_ne!(one, draw(asked, at.path()).unwrap(), "{asked:?}");
            assert_eq!(taken(&one), port.is_some());
            assert_eq!(answers(&one), port.is_some());
        }
        let folder = at.path().join("own");
        assert_eq!(
            draw(Requested::Folder, &folder).unwrap(),
            folder.to_str().unwrap()
        );
        assert!(folder.is_dir());
    }
}
