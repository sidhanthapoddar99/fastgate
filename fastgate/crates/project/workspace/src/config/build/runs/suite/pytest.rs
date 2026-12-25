//! pytest's own keys.

use super::{Owned, Rules, SuiteTool, WorkerDatabase};
use crate::config::form::facts::pytest_words;
use crate::config::keys::target::TargetDef;
use fastgate_base::env::PYTEST_WORKERS_ENV;
use fastgate_diag::{Diagnostic, codes};

pub(super) const RULES: Rules = Rules {
    keys: &[
        "cwd",
        "paths",
        "args",
        "settings-args",
        "executable",
        "split",
        "database",
        "worker-urls-env",
    ],
    owned: &[
        Owned {
            flags: &["--basetemp"],
            why: "every pytest process needs a temporary folder of its own, on a short path",
        },
        Owned {
            flags: &["--collect-only", "--co", "--collectonly"],
            why: "a run that only lists its tests proves nothing",
        },
    ],
};

pub(super) fn tool(def: &TargetDef, faults: &mut Vec<Diagnostic>) -> SuiteTool {
    let split = def.split.as_ref().is_none_or(|split| split.value);
    let database = match (&def.database, &def.worker_urls_env) {
        (None, None) => None,
        (Some(key), None) | (None, Some(key)) => {
            faults.push(key.diagnostic(
                &codes::config::BAD_VALUE,
                "pytest needs both database and worker-urls-env",
            ));
            None
        }
        (Some(db), Some(urls)) => {
            if let Some(why) = invalid(def, split, &urls.value) {
                faults.push(urls.diagnostic(&codes::config::BAD_VALUE, why));
            }
            Some(WorkerDatabase {
                name: db.value.clone(),
                urls_env: urls.value.clone(),
            })
        }
    };
    SuiteTool::Pytest {
        split,
        database,
        workers: workers(def),
        batch: None,
    }
}

fn invalid(def: &TargetDef, split: bool, name: &str) -> Option<&'static str> {
    if split {
        return Some("use split = false for an isolated pytest controller");
    }
    if !fastgate_base::env::worker_urls_name(name)
        || def.env.keys().any(|k| k.eq_ignore_ascii_case(name))
    {
        return Some(
            "worker-urls-env must name a free, portable variable outside tool, libpq and fastgate settings",
        );
    }
    if SuiteTool::sets_worker_count(def) {
        return Some("fastgate sets the xdist worker count from the database grant");
    }
    None
}

/// The processes that pytest-xdist starts for one pytest, beside that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PytestWorkers {
    /// So many, and `0` when nothing asks for any.
    Fixed(u32),
    /// As many as [`PYTEST_WORKERS_ENV`] says, and no more than this many.
    Told(u32),
    /// The arguments name them in a way that gives no number, such as `--tx`.
    Open,
}

/// The variable with words that pytest puts before those of its command line.
const ADDED_ENV: &str = "PYTEST_ADDOPTS";

/// What the words for one pytest say of xdist's workers. Of two that say the same thing pytest takes
/// the later one.
#[derive(Debug, Default, PartialEq, Eq)]
struct Said<'a> {
    /// The value of `--numprocesses`, empty when it is missing.
    count: Option<&'a str>,
    /// The value of `--maxprocesses`.
    most: Option<&'a str>,
    /// Each worker is named by itself, as with `--tx`. A count wins over that.
    named: bool,
    /// The plugin is turned off.
    off: bool,
    settings: Settings<'a>,
}

/// Which words of the project's settings pytest takes.
#[derive(Debug, Default, PartialEq, Eq)]
enum Settings<'a> {
    /// Those of the file that it finds itself.
    #[default]
    Found,
    /// Those of a file that the words name, which nothing here reads.
    Elsewhere,
    /// These, in place of what a file says.
    Given(&'a str),
}

impl<'a> Said<'a> {
    fn then(mut self, words: impl IntoIterator<Item = &'a str>) -> Self {
        let mut words = words.into_iter().take_while(|word| *word != "--");
        while let Some(word) = words.next() {
            let Some((option, value)) = option(word) else {
                continue;
            };
            let mut value = || value.or_else(|| words.next()).unwrap_or_default();
            match option {
                "n" | "--numprocesses" => self.count = Some(value()),
                "--maxprocesses" => self.most = Some(value()),
                "--tx" | "--px" => (_, self.named) = (value(), true),
                "p" => self.off |= value() == "no:xdist",
                "c" | "--config-file" => (_, self.settings) = (value(), Settings::Elsewhere),
                "o" | "--override-ini" => {
                    if let Some(given) = value().strip_prefix("addopts=") {
                        self.settings = Settings::Given(given);
                    }
                }
                _ => {}
            }
        }
        self
    }

    /// `own` is the project's own [`PYTEST_WORKERS_ENV`].
    fn workers(&self, own: Option<&str>) -> PytestWorkers {
        match self.count {
            _ if self.off => PytestWorkers::Fixed(0),
            None if self.named => PytestWorkers::Open,
            count => counted(count, self.most, own),
        }
    }
}

/// An option without its one dash, or with its two, and the value in the same word. Letters that take
/// no value can stand before one that does, as in `-xn4`.
fn option(word: &str) -> Option<(&str, Option<&str>)> {
    if word.starts_with("--") {
        let split = word.split_once('=');
        return Some(split.map_or((word, None), |(name, value)| (name, Some(value))));
    }
    let letters = word
        .strip_prefix('-')?
        .trim_start_matches(['l', 'q', 's', 'v', 'x']);
    let (name, value) = letters.split_at(letters.chars().next()?.len_utf8());
    let value = value.strip_prefix('=').unwrap_or(value);
    Some((name, Some(value).filter(|value| !value.is_empty())))
}

fn args(def: &TargetDef) -> impl Iterator<Item = &str> {
    def.args.iter().map(|arg| arg.value.as_str())
}

/// Whether the target's own arguments say anything of xdist's workers. They are the last words of
/// the command line, so they would win over a number that fastgate sets.
pub(super) fn sets_workers(def: &TargetDef) -> bool {
    let said = Said::default().then(args(def));
    said.count.is_some() || said.most.is_some() || said.named || said.off
}

fn own_count(def: &TargetDef) -> Option<&str> {
    let own = def.env.get(PYTEST_WORKERS_ENV);
    own.map(|own| own.value.as_str())
}

/// The workers that the target's own arguments ask for.
pub(super) fn workers_of_args(def: &TargetDef) -> PytestWorkers {
    Said::default().then(args(def)).workers(own_count(def))
}

/// The workers that pytest starts for the settings of the project, [`ADDED_ENV`] and the arguments,
/// which it takes in this order.
fn workers(def: &TargetDef) -> PytestWorkers {
    let env = def.env.get(ADDED_ENV);
    let env = env.map(|env| pytest_words(&env.value)).unwrap_or_default();
    let line = || env.iter().map(String::as_str).chain(args(def));
    let settings = match Said::default().then(line()).settings {
        Settings::Found => def
            .settings_args
            .iter()
            .map(|word| word.value.clone())
            .collect(),
        // Threads that one process leaves idle cost less than workers that share one.
        Settings::Elsewhere => vec!["--numprocesses=auto".to_owned()],
        Settings::Given(words) => pytest_words(words),
    };
    let settings = Said::default().then(settings.iter().map(String::as_str));
    settings.then(line()).workers(own_count(def))
}

/// `asked` is the value of `--numprocesses`, `most` that of `--maxprocesses`, where `0` is no limit,
/// and `own` the project's own [`PYTEST_WORKERS_ENV`].
fn counted(asked: Option<&str>, most: Option<&str>, own: Option<&str>) -> PytestWorkers {
    let Ok(most) = most.map_or(Ok(0), str::parse::<u32>) else {
        return PytestWorkers::Open;
    };
    let most = if most == 0 { u32::MAX } else { most };
    let asked = match (asked, own) {
        (Some("auto" | "logical"), None) => return PytestWorkers::Told(most),
        (Some("auto" | "logical"), own) => own,
        (asked, _) => asked,
    };
    asked
        .map_or(Ok(0), str::parse::<u32>)
        .map_or(PytestWorkers::Open, |n| PytestWorkers::Fixed(n.min(most)))
}

#[cfg(test)]
mod tests {
    use super::{PytestWorkers as W, Said, counted, workers};
    use crate::config::build::read::read_project;
    use crate::config::de::Sink;
    use crate::config::keys::target::TargetDef;
    use crate::config::tree::toml_doc;

    #[test]
    fn the_workers_are_those_that_xdist_starts_for_the_same_words() {
        for (asked, most, own, workers) in [
            (None, None, None, W::Fixed(0)),
            (Some("4"), None, None, W::Fixed(4)),
            (Some("4"), None, Some("9"), W::Fixed(4)),
            (Some("4"), Some("2"), None, W::Fixed(2)),
            (Some("0"), None, None, W::Fixed(0)),
            (Some("auto"), None, None, W::Told(u32::MAX)),
            (Some("logical"), Some("0"), None, W::Told(u32::MAX)),
            (Some("auto"), Some("3"), None, W::Told(3)),
            (Some("auto"), None, Some("6"), W::Fixed(6)),
            (Some("auto"), Some("3"), Some("6"), W::Fixed(3)),
            (Some("auto"), None, Some("many"), W::Open),
            (Some("many"), None, None, W::Open),
            (Some("4"), Some("x"), None, W::Open),
        ] {
            assert_eq!(
                counted(asked, most, own),
                workers,
                "{asked:?} {most:?} {own:?}"
            );
        }
    }

    /// A target with these arguments and settings, and `PYTEST_ADDOPTS`.
    fn target(settings: &str, env: &str, args: &str) -> TargetDef {
        let words = |text: &str| {
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let text = format!(
            "[target.t]\nrunner = 'pytest'\nsettings-args = {:?}\nargs = {:?}\n\
             env = {{ PYTEST_ADDOPTS = {env:?} }}\n",
            words(settings),
            words(args)
        );
        let tree = toml_doc::parse(&text, "fastgate.toml".as_ref()).expect("a config");
        let sink = Sink::default();
        let project = read_project(&tree, &sink);
        assert!(sink.is_empty(), "{:#?}", sink.into_diagnostics());
        project.target["t"].value.clone()
    }

    #[test]
    fn the_later_word_wins_over_the_settings_the_variable_and_the_arguments() {
        let auto = W::Told(u32::MAX);
        for (settings, env, args, expected) in [
            ("", "", "", W::Fixed(0)),
            ("-q -n auto", "", "", auto),
            ("-n=4", "", "", W::Fixed(4)),
            ("-xvn4", "", "", W::Fixed(4)),
            ("-n auto", "-n 3", "", W::Fixed(3)),
            ("-n auto", "-n 3", "-n2", W::Fixed(2)),
            ("-n 4", "", "--numprocesses logical", auto),
            ("-n auto", "", "--maxprocesses=3", W::Told(3)),
            ("-n 4 -n 0", "", "", W::Fixed(0)),
            ("-n auto", "", "-n0", W::Fixed(0)),
            ("-n auto", "", "-p no:xdist", W::Fixed(0)),
            ("-pno:xdist", "", "", W::Fixed(0)),
            ("-p no:cacheprovider", "", "", W::Fixed(0)),
            ("--tx 3*popen --dist load", "", "", W::Open),
            ("--tx 3*popen", "", "-n 2", W::Fixed(2)),
            ("-n $JOBS", "", "", W::Open),
            ("-n", "", "", W::Open),
            ("-n 4", "", "-o addopts=", W::Fixed(0)),
            ("-n 4", "", "-o addopts=-n2", W::Fixed(2)),
            ("-n 4", "", "-o cache_dir=x", W::Fixed(4)),
            // The settings in a file that is not read here.
            ("-n 4", "", "-c other.ini", auto),
            ("-n 4", "", "-c other.ini -n 2", W::Fixed(2)),
            ("", "", "tests -- -n4", W::Fixed(0)),
            ("", "", "-k n4", W::Fixed(0)),
        ] {
            let def = target(settings, env, args);
            assert_eq!(workers(&def), expected, "{settings:?} {env:?} {args:?}");
        }
    }

    #[test]
    fn only_the_arguments_of_the_target_set_the_count_against_fastgates_own() {
        for (settings, args, sets) in [
            ("-n auto", "", false),
            ("", "-q", false),
            ("", "-n 2", true),
            ("", "--maxprocesses=2", true),
            ("", "-p no:xdist", true),
        ] {
            assert_eq!(
                super::sets_workers(&target(settings, "", args)),
                sets,
                "{args:?}"
            );
        }
        assert_eq!(Said::default(), Said::default().then(["-q", "tests"]));
    }
}
