//! Every call of `curl`. What `curl` says of a transfer comes on marker lines of this module's own,
//! after what it fetched, so nothing is guessed from a page.

use crate::source::Source;
use fastgate_base::launch;
use fastgate_diag::{Diagnostic, codes::cli as code};
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

const LATEST: &str = "fastgate-latest ";
const SUMS: &str = "fastgate-sums ";
const ANSWER: &str = "fastgate-answer ";
/// `curl` found no such local file.
const NO_FILE: i32 = 37;

/// What the newest release's page and its SHA256SUMS answered.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Newest {
    /// Where the page led, whose end names the release's tag.
    pub(crate) led_to: Option<String>,
    /// The SHA256SUMS file, when it came.
    pub(crate) sums: Option<String>,
    /// Both gave an answer that holds, "not there" included. A busy server or no network gives none.
    pub(crate) reached: bool,
}

/// Asks for both in one call. The page is not followed, because only its first redirect names the
/// release: the last address of a file on GitHub is a store's. Nothing is
/// tried again: the look is made another time, and an update goes on to the list.
pub(crate) fn ask_newest(source: &Source) -> Command {
    let mut curl = curl(source, 0, 30);
    // A person's own curl settings may follow redirects.
    curl.args(["-sS", "-I", "--no-location", "-w"])
        .arg(format!("\n{LATEST}%{{http_code}} %{{redirect_url}}\n"))
        .arg(format!("{}/latest", source.base))
        .arg("--next");
    limits(&mut curl, source, 0, 30);
    curl.args(["-sS", "-L", "-w"])
        .arg(format!("\n{SUMS}%{{http_code}}\n"))
        .arg(format!("{}/latest/download/SHA256SUMS", source.base));
    curl
}

/// Reads the answer of [`ask_newest`].
pub(crate) fn read_newest(text: &str) -> Newest {
    let mut newest = Newest::default();
    let Some((_, rest)) = text.split_once(&format!("\n{LATEST}")) else {
        return newest;
    };
    let (line, rest) = rest.split_once('\n').unwrap_or((rest, ""));
    let (page, led_to) = line.trim_end().split_once(' ').unwrap_or((line, ""));
    newest.led_to = (!led_to.is_empty()).then(|| led_to.to_owned());
    if let Some((body, status)) = rest.rsplit_once(&format!("\n{SUMS}")) {
        // A local file has no status of its own.
        let came = matches!(status.trim(), "200" | "000") && !body.trim().is_empty();
        newest.sums = came.then(|| body.to_owned());
        newest.reached = came || (answers(page) && answers(status));
    }
    newest
}

/// Whether a status says what is there, or that nothing is.
fn answers(status: &str) -> bool {
    let status = status.trim();
    status == "404" || status.starts_with(['2', '3'])
}

/// The text at `url`, or `None` when the server, or the disk, says that it is not there.
pub(crate) fn text(source: &Source, url: &str) -> fastgate_diag::Result<Option<String>> {
    let mut curl = plain(source, url);
    answer(url, launch::output(&mut curl))
}

/// The list of releases. GitHub allows a caller with a token more requests; the token goes to
/// `curl` on its stdin, because every process can read another's arguments.
pub(crate) fn list(source: &Source) -> fastgate_diag::Result<Option<String>> {
    let token = std::env::var("GITHUB_TOKEN").ok();
    let token = token.filter(|t| {
        source.github && !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
    });
    let Some(token) = token else {
        return text(source, &source.list);
    };
    let mut curl = plain(source, &source.list);
    curl.args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let config = format!(
        "header = \"Authorization: Bearer {}\"\n",
        token.replace('\\', "\\\\")
    );
    answer(&source.list, with_input(&mut curl, &config))
}

/// Downloads `url` into `file`, with `curl`'s progress bar on stderr when `progress`.
pub(crate) fn download(
    source: &Source,
    url: &str,
    file: &Path,
    progress: bool,
) -> fastgate_diag::Result<()> {
    let mut curl = curl(source, 3, 900);
    curl.args(["-f", "-L", if progress { "--progress-bar" } else { "-sS" }])
        .arg("-o")
        .arg(file)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(match progress {
            true => Stdio::inherit(),
            false => Stdio::piped(),
        });
    let done = launch::spawn(&mut curl).and_then(std::process::Child::wait_with_output);
    let done = done.map_err(|e| no_curl(&e))?;
    match done.status.success() {
        true => Ok(()),
        false => Err(unreadable(url, &why(&done))),
    }
}

fn plain(source: &Source, url: &str) -> Command {
    let mut curl = curl(source, 3, 60);
    curl.args(["-sS", "-L", "-w"])
        .arg(format!("\n{ANSWER}%{{http_code}}\n"))
        .arg(url);
    curl
}

fn curl(source: &Source, tries: u32, seconds: u32) -> Command {
    let mut curl = Command::new("curl");
    limits(&mut curl, source, tries, seconds);
    curl
}

/// The limits of one transfer. `--next` forgets them, so each transfer of a call sets its own.
fn limits(curl: &mut Command, source: &Source, tries: u32, seconds: u32) {
    if source.github {
        curl.args(["--proto", "=https"]);
    }
    if tries > 0 {
        curl.arg("--retry").arg(tries.to_string());
    }
    curl.args(["--connect-timeout", "10", "--max-time"])
        .arg(seconds.to_string());
}

fn with_input(command: &mut Command, input: &str) -> io::Result<Output> {
    let mut child = launch::spawn(command)?;
    if let Some(mut stdin) = child.stdin.take() {
        // A `curl` that ended early says why itself.
        drop(stdin.write_all(input.as_bytes()));
    }
    child.wait_with_output()
}

fn answer(url: &str, done: io::Result<Output>) -> fastgate_diag::Result<Option<String>> {
    let done = done.map_err(|e| no_curl(&e))?;
    if done.status.code() == Some(NO_FILE) {
        return Ok(None);
    }
    let said = String::from_utf8_lossy(&done.stdout);
    let (body, status) = said.rsplit_once(&format!("\n{ANSWER}")).unwrap_or(("", ""));
    match status.trim() {
        _ if !done.status.success() => Err(unreadable(url, &why(&done))),
        "200" | "000" => Ok(Some(body.to_owned())),
        "404" => Ok(None),
        status => Err(unreadable(url, &format!("the server answered {status}"))),
    }
}

/// What `curl` said of its failure, or how it ended when its words went to the terminal.
fn why(done: &Output) -> String {
    let said = String::from_utf8_lossy(&done.stderr);
    match said.trim() {
        "" => format!("curl ended with {}", done.status),
        said => said.to_owned(),
    }
}

pub(crate) fn unreadable(url: &str, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UPDATE_UNREADABLE,
        format!("{url} could not be read: {why}"),
    )
    .boxed()
}

fn no_curl(error: &io::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UPDATE_UNREADABLE,
        format!("curl, which reads the releases, could not start: {error}"),
    )
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read_from_the_marker_lines_alone() {
        let text = "HTTP/2 302\r\nlocation: x\r\n\r\n\nfastgate-latest 302 https://h/tag/v0.3.2\n\
                    aa  one\nbb  two\n\nfastgate-sums 200\n";
        let read = read_newest(text);
        assert_eq!(read.led_to.as_deref(), Some("https://h/tag/v0.3.2"));
        assert_eq!(read.sums.as_deref(), Some("aa  one\nbb  two\n"));
        assert!(read.reached);
        let offline = read_newest("\nfastgate-latest 000 \n\nfastgate-sums 000\n");
        assert_eq!(offline, Newest::default());
        let missing = read_newest("\nfastgate-latest 404 \nNot Found\nfastgate-sums 404\n");
        assert!(missing.reached && missing.sums.is_none() && missing.led_to.is_none());
        let busy = read_newest("\nfastgate-latest 302 https://h/tag/v1.0.0\n\nfastgate-sums 503\n");
        assert!(!busy.reached, "asked again later");
        assert_eq!(read_newest("cut off"), Newest::default());
    }

    #[test]
    fn github_is_read_over_https_alone_in_both_transfers() {
        let github = Source {
            github: true,
            ..Source::at("https://h/releases")
        };
        let count = |source: &Source, word: &str| {
            let asked = ask_newest(source);
            asked.get_args().filter(|a| *a == word).count()
        };
        assert_eq!(count(&github, "=https"), 2);
        assert_eq!(count(&github, "--max-time"), 2);
        assert_eq!(count(&github, "--retry"), 0);
        assert_eq!(count(&Source::at("/r"), "=https"), 0);
    }
}
