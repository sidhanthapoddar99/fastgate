//! `fastgate report send <file>`: sends exactly the file the person read, as an issue on
//! fastgate's own repository, through `gh`; without a logged-in `gh`, a filled-in new-issue link.
//! The file is checked before anything else, and a send needs a yes, so a bad file or a missing yes
//! never reaches `gh`.

use super::gh;
use crate::frame::confirm::{self, Answer};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_store::Home;
use std::path::{Path, PathBuf};

/// The most characters GitHub takes in an issue's body.
const BODY_LIMIT: usize = 65_536;

/// How many encoded bytes of the title the new-issue link holds.
const LINK_TITLE: usize = 256;

/// How many encoded bytes of the report's "What happened" section the link holds. With the title
/// and the note, the link stays well under the length a browser or GitHub refuses.
const LINK_SUMMARY: usize = 1_500;

pub(super) const DOC: Doc = Doc {
    path: "report send",
    examples: &[
        Example {
            run: "fastgate report send --help",
            does: "Show how a drafted report is sent, and what is sent",
        },
        Example {
            run: "fastgate report send report.md --yes --help",
            does: "The same help; --yes sends without asking, once the person asked for the report",
        },
    ],
    failing: &[Example {
        run: "fastgate report send missing.md --yes",
        does: "Exit 2: there is no report file to send, so nothing goes out",
    }],
    related: &["report draft --help"],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/report-send.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("send")
        .about("Send a drafted report as an issue on fastgate's GitHub, after a yes")
        .long_about(
            "Send exactly the named report file as a new issue on fastgate's own GitHub \
             repository, with its first line as the title. It is the only fastgate command that \
             sends a report anywhere. With gh on PATH and logged in to github.com, gh creates the \
             issue and its URL is printed. Otherwise nothing is sent: a new-issue link with the \
             title and the start of the report filled in is printed, with the file to paste into \
             it. On a terminal it asks first; with no terminal, or with --json, it sends only with \
             --yes. A person who asks for the report, or says yes after reading the draft, has \
             given that yes. A body over GitHub's 65,536 characters is refused.",
        )
        .arg(
            Arg::new("file")
                .required(true)
                .value_name("FILE")
                .help("The report file `fastgate report draft` wrote"),
        )
        .arg(Arg::new("yes").long("yes").action(ArgAction::SetTrue).help(
            "Send without asking; pass it when the person asked for the report or said yes to it",
        ))
}

pub(super) fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let path = PathBuf::from(m.get_one::<String>("file").map_or("", String::as_str));
    let report = Report::read(&path)?;
    let reach = gh::reach();
    if reach != gh::Reach::LoggedIn {
        return Ok(by_hand(&report, reach));
    }
    if !m.get_flag("yes") {
        let question = "Send this report as a public issue on fastgate's GitHub?";
        match confirm::ask(ctx.json, &report.text, question) {
            Ok(Answer::Yes) => {}
            Ok(Answer::No) => return Ok(outcome(&report, reach, None, None, "Not sent.\n")),
            Ok(Answer::NotAsked) | Err(_) => return Err(not_confirmed()),
        }
    }
    let url = gh::create(&report.title, &report.text).map_err(|words| {
        Diagnostic::error(
            &cli_code::REPORT_NOT_SENT,
            format!("gh could not create the issue: {words}"),
        )
    })?;
    note(&report, &url);
    let text = format!("Sent: {url}\n");
    Ok(outcome(&report, reach, Some(&url), None, &text))
}

/// Notes that the fault that the report is about is the issue at `url`, so the next run that shows it
/// says so. Without the note it says that nobody reported it, and the sent report is still a success.
fn note(report: &Report, url: &str) {
    let home = || Home::existing(&fastgate_store::locate().ok()?).ok()?;
    if let Some(kind) = super::draft::about(what_happened(&report.text))
        && let Some(home) = home()
    {
        let _ = crate::fault::sent(home.root(), kind, url);
    }
}

/// A report file as it will go out.
struct Report {
    path: PathBuf,
    title: String,
    text: String,
}

impl Report {
    fn read(path: &Path) -> Result<Self, Failure> {
        let fault = |why: String| -> Failure {
            Diagnostic::error(
                &cli_code::REPORT_NOT_A_REPORT,
                format!("{} {why}, so nothing was sent", path.display()),
            )
            .into()
        };
        let text =
            std::fs::read_to_string(path).map_err(|e| fault(format!("cannot be read: {e}")))?;
        let title = text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("# "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| fault("does not start with a `# ` title line".into()))?
            .to_owned();
        let length = text.chars().count();
        if length > BODY_LIMIT {
            return Err(Diagnostic::error(
                &cli_code::REPORT_TOO_LONG,
                format!(
                    "{} holds {length} characters and GitHub takes at most {BODY_LIMIT}, so \
                     nothing was sent",
                    path.display()
                ),
            )
            .into());
        }
        let path = path
            .canonicalize()
            .map_err(|e| fault(format!("cannot be resolved: {e}")))?;
        Ok(Self { path, title, text })
    }
}

fn not_confirmed() -> Failure {
    Diagnostic::error(
        &cli_code::REPORT_NOT_CONFIRMED,
        "there is no terminal to ask on, so nothing was sent; pass --yes once the person has \
         read the file and said yes",
    )
    .into()
}

/// Without a logged-in `gh`: a link the person opens, and the file they paste. Nothing is sent.
fn by_hand(report: &Report, reach: gh::Reach) -> Outcome {
    let link = new_issue_link(report);
    let why = match reach {
        gh::Reach::Missing => "gh is not on PATH",
        gh::Reach::LoggedOut | gh::Reach::LoggedIn => "gh is not logged in to github.com",
    };
    let text = format!(
        "Nothing was sent: {why}.\nOpen this link to start the issue:\n{link}\nThen paste the \
         whole of {} into its body, in place of the start the link filled in.\n",
        report.path.display()
    );
    outcome(report, reach, None, Some(&link), &text)
}

fn outcome(
    report: &Report,
    reach: gh::Reach,
    url: Option<&str>,
    link: Option<&str>,
    text: &str,
) -> Outcome {
    Outcome::new()
        .text(text)
        .field("path", &report.path)
        .field("title", &report.title)
        .field("sent", url.is_some())
        .field("url", url)
        .field("link", link)
        .field("gh", reach)
}

/// A new-issue link with the title and the report's first words; the person pastes the rest.
fn new_issue_link(report: &Report) -> String {
    let mut body = encode(what_happened(&report.text), LINK_SUMMARY);
    body.push_str(&encode(
        "\n\n(Only the summary is here: paste the full report below it.)\n",
        usize::MAX,
    ));
    format!(
        "https://github.com/{}/issues/new?title={}&body={body}",
        gh::REPO,
        encode(&report.title, LINK_TITLE),
    )
}

/// The text of the report's "What happened" section: the person's own words, redacted. The
/// rest stays out of the link, because a link ends up in browser history and logs.
fn what_happened(text: &str) -> &str {
    let Some((_, after)) = text.split_once("\n## What happened\n") else {
        return "";
    };
    after.split("\n## ").next().unwrap_or("").trim()
}

/// Percent-encodes every byte but the unreserved ones, so the link survives as one word, and
/// stops before the character that would take it past `limit` bytes.
fn encode(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut buf = [0; 4];
    for c in text.chars() {
        let mut piece = String::new();
        for byte in c.encode_utf8(&mut buf).bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                piece.push(char::from(byte));
            } else {
                piece.push_str(&format!("%{byte:02X}"));
            }
        }
        if out.len() + piece.len() > limit {
            break;
        }
        out.push_str(&piece);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::encode;

    #[test]
    fn a_link_keeps_only_unreserved_bytes_as_they_are() {
        assert_eq!(
            encode("a b&c=d/é#", usize::MAX),
            "a%20b%26c%3Dd%2F%C3%A9%23"
        );
        assert_eq!(encode("ab é", 7), "ab%20");
    }
}
