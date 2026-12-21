//! Reads the lists' files with `curl`, straight from its output, so a reader can stop where it has
//! what it needs and nothing lands in a file.

use fastgate_base::env::ADVISORIES_ENV;
use fastgate_base::launch;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

/// Where OSV publishes its lists.
const OSV: &str = "https://osv-vulnerabilities.storage.googleapis.com";

/// The longest one transfer may take, in seconds. The whole of npm is 225 MB.
const LONGEST: &str = "900";

/// Where the lists come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    base: String,
}

impl Source {
    /// The address `FASTGATE_ADVISORIES` names, laid out as OSV's, else OSV for a release build. A
    /// development build has none, so it never asks the network by itself.
    pub fn of_this_process(release_build: bool) -> Result<Self, String> {
        let named = std::env::var(ADVISORIES_ENV).unwrap_or_default();
        let named = named.trim();
        match named {
            "" if release_build => Ok(Self::at(OSV)),
            "" => Err(format!(
                "this is a development build, which reads no list by itself; set {ADVISORIES_ENV} \
                 to an address"
            )),
            _ if named.starts_with("https://") || named.starts_with("http://") => {
                Ok(Self::at(named))
            }
            _ => Err(format!(
                "{ADVISORIES_ENV} is `{named}`, which does not start with https:// or http://"
            )),
        }
    }

    pub fn at(address: &str) -> Self {
        let base = address.trim().trim_end_matches('/').to_owned();
        Self { base }
    }

    /// The host the lists come from, or the whole address of one a person named.
    pub fn name(&self) -> &str {
        match self.base == OSV {
            true => "osv.dev",
            false => &self.base,
        }
    }

    fn curl(&self) -> Command {
        let mut curl = Command::new("curl");
        // A plain address is only ever a mirror that a person named.
        let plain = self.base.starts_with("http://");
        curl.args(["--proto", if plain { "=http" } else { "=https" }])
            .args(["-sS", "--no-location", "--globoff"])
            .args(["--connect-timeout", "10", "--max-time", LONGEST])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        curl
    }

    /// Asks for one file. `known` is the ETag of the copy already read, and `last` asks for that
    /// many bytes of its end alone.
    pub(crate) fn open(
        &self,
        file: &str,
        known: Option<&str>,
        last: Option<u32>,
    ) -> Result<Answer, String> {
        let url = format!("{}/{file}", self.base);
        let mut curl = self.curl();
        curl.args(["--include", "--suppress-connect-headers"]);
        if let Some(etag) = known {
            curl.arg("--header").arg(format!("If-None-Match: {etag}"));
        }
        if let Some(last) = last {
            curl.arg("--range").arg(format!("-{last}"));
        }
        let mut body = Body::start(curl.arg(&url))?;
        match head(&mut body.from) {
            Ok(Some((status, etag))) => Ok(Answer { status, etag, body }),
            Ok(None) => Err(format!("{url}: {}", body.why())),
            Err(e) => Err(format!("{url}: {e}")),
        }
    }

    /// Several small files one after another over one connection, as one text without separators.
    /// A file that is not there leaves nothing in it.
    pub(crate) fn open_each(&self, files: impl Iterator<Item = String>) -> Result<Body, String> {
        let mut curl = self.curl();
        curl.args(["--fail", "--config", "-"]).stdin(Stdio::piped());
        let list: String = files
            .map(|file| format!("url = \"{}/{file}\"\n", self.base))
            .collect();
        let mut body = Body::start(&mut curl)?;
        if let Some(mut stdin) = body.child.stdin.take() {
            // `curl` reads its whole list before it asks for anything. One that ended early says
            // why itself.
            drop(stdin.write_all(list.as_bytes()));
        }
        Ok(body)
    }
}

/// The start of an answer, with its body still to be read.
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) etag: Option<String>,
    pub(crate) body: Body,
}

/// What `curl` is still printing. Dropping it stops the transfer.
pub(crate) struct Body {
    from: BufReader<ChildStdout>,
    child: Child,
}

impl Body {
    fn start(curl: &mut Command) -> Result<Self, String> {
        let failed = |e: io::Error| format!("curl, which reads the lists, could not start: {e}");
        let mut child = launch::spawn(curl).map_err(failed)?;
        let out = child.stdout.take().ok_or("curl has no output to read")?;
        Ok(Self {
            from: BufReader::with_capacity(1 << 16, out),
            child,
        })
    }

    /// Why the transfer ended early, in `curl`'s words. Only for one that has ended.
    pub(crate) fn why(&mut self) -> String {
        let mut said = String::new();
        if let Some(stderr) = self.child.stderr.take() {
            drop(stderr.take(4096).read_to_string(&mut said));
        }
        match said.trim() {
            "" => "the answer ended early".to_owned(),
            said => said.lines().next().unwrap_or_default().to_owned(),
        }
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.from.read(buf)
    }
}

impl BufRead for Body {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.from.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.from.consume(amount);
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// The status and the ETag before the body. `None` when nothing came.
fn head(from: &mut impl BufRead) -> io::Result<Option<(u16, Option<String>)>> {
    loop {
        let (mut status, mut etag) = (None, None);
        loop {
            let mut line = String::new();
            // One header is never longer than this.
            if from.by_ref().take(1 << 16).read_line(&mut line)? == 0 {
                return Ok(None);
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if line.starts_with("HTTP/") {
                status = line.split(' ').nth(1).and_then(|code| code.parse().ok());
            } else if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("etag")
            {
                etag = Some(value.trim().to_owned());
            }
        }
        match status {
            // An interim answer, such as "100 Continue", comes before the real one.
            Some(100..=199) => {}
            Some(status) => return Ok(Some((status, etag))),
            None => return Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_head_ends_at_the_blank_line_and_an_interim_answer_is_skipped() {
        let mut text =
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200 \r\nETag: \"a:b\"\r\n\r\nbody".as_bytes();
        let read = head(&mut text).expect("reads");
        assert_eq!(read, Some((200, Some("\"a:b\"".to_owned()))));
        assert_eq!(text, b"body");
        assert_eq!(head(&mut "".as_bytes()).expect("reads"), None);
        assert_eq!(
            head(&mut "HTTP/1.1 200 OK\r\n".as_bytes()).expect("reads"),
            None
        );
    }

    #[test]
    fn osv_is_read_over_https_alone_and_a_mirror_as_it_was_named() {
        let proto = |source: &Source| {
            let curl = source.curl();
            curl.get_args().nth(1).map(|a| a.to_owned())
        };
        assert_eq!(proto(&Source::at(OSV)), Some("=https".into()));
        assert_eq!(
            proto(&Source::at("http://127.0.0.1:9/")),
            Some("=http".into())
        );
        assert_eq!(Source::at(OSV).name(), "osv.dev");
    }
}
