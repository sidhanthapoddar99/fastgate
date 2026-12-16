//! The look for a newer release that runs beside other work.

use crate::fetch;
use crate::find::version_of;
use crate::source::{Source, archive};
use std::io::Read;
use std::process::{Child, Stdio};

/// Longer than any answer, whose SHA256SUMS has a line for each system.
const MOST: u64 = 64 * 1024;

/// A look for the newest release that runs beside other work and is never waited for.
#[derive(Debug)]
pub struct Look {
    child: Child,
}

impl Look {
    pub fn start(source: &Source) -> std::io::Result<Self> {
        let mut ask = fetch::ask_newest(source);
        ask.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let child = fastgate_base::launch::spawn(&mut ask)?;
        Ok(Self { child })
    }

    /// What it found when it has ended: the newest release, or none with a file for this system.
    /// `None` when it has not ended or no server answered, so it is tried again; one that has not
    /// ended is then stopped, so nothing outlives the caller.
    pub fn finish(mut self) -> Option<Option<String>> {
        self.child.try_wait().ok()??;
        let mut said = Vec::new();
        let stdout = self.child.stdout.take()?;
        stdout.take(MOST).read_to_end(&mut said).ok()?;
        let newest = fetch::read_newest(&String::from_utf8_lossy(&said));
        if !newest.reached {
            return None;
        }
        let found = archive().and_then(|archive| version_of(&newest, &archive));
        Some(found.map(|(version, _)| version))
    }
}

impl Drop for Look {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::{Releases, serve};
    use std::time::{Duration, Instant};

    fn ended(look: &mut Look) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = fastgate_base::launch::wait_until(&mut look.child, deadline);
        assert!(status.expect("waited").is_some(), "curl ends");
    }

    #[test]
    fn a_look_that_ended_names_the_newest_release_or_none_for_this_system() {
        let releases = Releases::new();
        releases.add("0.3.2");
        releases.add_without_this_system("0.3.3");
        for (latest, found) in [("0.3.2", Some("0.3.2".to_owned())), ("0.3.3", None)] {
            releases.latest(latest);
            let mut look = Look::start(&serve(&releases, latest)).expect("curl starts");
            ended(&mut look);
            assert_eq!(look.finish(), Some(found), "{latest}");
        }
    }

    #[test]
    fn a_look_no_server_answers_is_tried_again() {
        let port = {
            let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            gone.local_addr().expect("its address").port()
        };
        let source = Source::at(&format!("http://127.0.0.1:{port}"));
        let mut look = Look::start(&source).expect("curl starts");
        ended(&mut look);
        assert_eq!(look.finish(), None);
    }

    #[test]
    fn a_look_that_has_not_ended_is_stopped_and_leaves_nothing() {
        // It takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = silent.local_addr().expect("its address");
        let source = Source::at(&format!("http://{address}"));
        let look = Look::start(&source).expect("curl starts");
        let pid = look.child.id();
        let start = Instant::now();
        assert_eq!(look.finish(), None);
        assert!(start.elapsed() < Duration::from_secs(5), "never waited for");
        if cfg!(target_os = "linux") {
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        }
    }
}
