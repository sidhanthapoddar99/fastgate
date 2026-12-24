//! The lock files of servers that are gone. Each server has a port of its own, so without this they
//! pile up.
//!
//! Every taker checks that the file it locked is still the one at its path, so a removal under the
//! lock never lets two in. fastgate 0.7.0 and older do not check. One of those that opens a file just
//! as it goes can hold a place beside a new taker, so only the files of a port where nothing answers
//! go.

use crate::lock::{self, Mode};
use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

/// Removes the places and build turns of every port where no server answers, but those held now.
pub(crate) fn remove_gone() -> io::Result<()> {
    remove_in(&lock::admission_dir()?)
}

fn remove_in(directory: &Path) -> io::Result<()> {
    let mut silent = BTreeMap::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let Some(port) = entry.file_name().to_str().and_then(port_of) else {
            continue;
        };
        if !*silent.entry(port).or_insert_with(|| is_silent(port)) {
            continue;
        }
        let path = entry.path();
        if let Some(_held) = lock::try_acquire_removable(&path, Mode::Exclusive)? {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// The port in the name of a place or of a build turn.
fn port_of(name: &str) -> Option<u16> {
    let name = name.strip_suffix(".lock")?;
    let of = ["postgres-", "template-"];
    let rest = of.iter().find_map(|kind| name.strip_prefix(kind))?;
    rest.split_once('-')?.0.parse().ok()
}

/// Whether the port refuses a connection. Any other answer may come from a server.
fn is_silent(port: u16) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let answer = TcpStream::connect_timeout(&address, Duration::from_secs(1));
    answer.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{self, AddressFamily, SocketFlags, SocketType, socket_with};
    use std::net::TcpListener;

    /// A folder with the files of a port that answers and of one that does not, and what is left
    /// in it after the removal.
    #[test]
    fn only_the_free_files_of_a_port_without_a_server_go() {
        let folder = tempfile::tempdir().unwrap();
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let here = server.local_addr().unwrap().port();
        // Bound and never listening, it refuses, and no other test gets its port meanwhile.
        let silent = socket_with(
            AddressFamily::INET,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        net::bind(&silent, &SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let silent_at = SocketAddr::try_from(net::getsockname(&silent).unwrap()).unwrap();
        let gone = silent_at.port();
        let names = [
            format!("postgres-{gone}-0.lock"),
            format!("template-{gone}-fgt_a-b.lock"),
            format!("postgres-{gone}-1.lock"),
            format!("postgres-{here}-0.lock"),
            format!("template-{here}-fgt_a.lock"),
            "docker-12-3.lock".to_owned(),
            "fixtures".to_owned(),
        ];
        for name in &names {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        let held = lock::try_acquire(&folder.path().join(&names[2]), Mode::Exclusive).unwrap();
        remove_in(folder.path()).unwrap();
        let left: Vec<_> = names
            .iter()
            .filter(|name| folder.path().join(name).exists())
            .collect();
        assert_eq!(left, names[2..].iter().collect::<Vec<_>>());
        drop(held);
    }

    /// The waiter opened the file before it went, and then somebody took the new one.
    #[test]
    fn a_waiter_on_a_removed_file_waits_for_the_new_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("postgres-1-0.lock");
        let removing = lock::acquire(&path, Mode::Exclusive).unwrap();
        let (sent, taken) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn({
            let path = path.clone();
            move || {
                let held = lock::acquire_removable(&path, Mode::Exclusive).unwrap();
                sent.send(()).unwrap();
                drop(held);
            }
        });
        while lock::blocked_waiters(&path).unwrap() == 0 {
            std::thread::yield_now();
        }
        std::fs::remove_file(&path).unwrap();
        let next = lock::try_acquire_removable(&path, Mode::Exclusive).unwrap();
        assert!(next.is_some(), "the new file is free");
        drop(removing);
        let early = taken.recv_timeout(Duration::from_millis(300));
        assert!(early.is_err(), "two hold one place");
        drop(next);
        taken.recv_timeout(Duration::from_secs(30)).unwrap();
        waiter.join().unwrap();
    }
}
