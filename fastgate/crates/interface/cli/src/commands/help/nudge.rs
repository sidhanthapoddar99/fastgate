//! The last line of fastgate's own help when a coding agent asks for it: the command that installs
//! the fastgate skill when the agent lacks it, or a reminder to load it when it has it. A person,
//! CI or a script gets no line.
//!
//! It only looks at files, so help starts no program and opens no connection. Only the agents
//! whose skill folders this build knows get a yes or a no. Any other agent gets one line that
//! covers both cases, because a wrong "installed" would hide the install command.

use fastgate_base::starter::Starter;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The skill's name, which is also the name of its folder and of its plugin.
const SKILL: &str = "fastgate";

/// The marketplace that ships the skill as a plugin for Claude Code and Codex.
pub(crate) const MARKETPLACE: &str = "sidhanthapoddar99/sids-plugin-marketplace";

/// The plugin as both agents name it: `<plugin>@<marketplace>`.
const PLUGIN: &str = "fastgate@sids-plugin-marketplace";

/// The install command for every other agent.
pub(crate) const NPX: &str = "npx skills add sidhanthapoddar99/fastgate --skill fastgate";

const LOAD: &str = "load it before you edit a file in .fastgate/ or read a failed run";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Found {
    Installed,
    Missing,
    /// This build does not know where the agent keeps skills, or could not read a place it does.
    Unknown,
}

#[derive(Debug, Serialize)]
pub(crate) struct Nudge {
    agent: String,
    state: Found,
    line: String,
}

/// Where skills can be: the home, the folder help runs in, and the folders that Claude Code's and
/// Codex's own variables move their settings to.
#[derive(Debug, Default)]
struct Places {
    home: Option<PathBuf>,
    cwd: Option<PathBuf>,
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
}

impl Places {
    fn of_this_process() -> Self {
        let var = |name| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: var("HOME").or_else(|| var("USERPROFILE")),
            cwd: std::env::current_dir().ok(),
            claude: var("CLAUDE_CONFIG_DIR"),
            codex: var("CODEX_HOME"),
        }
    }

    fn in_home(&self, own: &Option<PathBuf>, folder: &str) -> Option<PathBuf> {
        own.clone()
            .or_else(|| Some(self.home.as_ref()?.join(folder)))
    }

    /// The project's folders, nearest first: the folder help runs in and those above it, up to the
    /// repository's top, which holds `.git`. The walk never reaches the home, because its agent
    /// folders hold the user's own settings, which a settings variable can move elsewhere.
    fn upward(&self) -> impl Iterator<Item = &Path> {
        let home = self.home.as_deref();
        let mut at_top = false;
        let folders = self.cwd.iter().flat_map(|cwd| cwd.ancestors());
        folders.take_while(move |folder| {
            if at_top || Some(*folder) == home {
                return false;
            }
            at_top = folder.join(".git").exists();
            true
        })
    }
}

impl Nudge {
    /// What the agent should do about the skill, in one line.
    pub(crate) fn line(&self) -> &str {
        &self.line
    }
}

/// The line for the agent that started this process, or `None` when no agent did.
pub(crate) fn for_this_process() -> Option<Nudge> {
    // A unit test runs inside whatever started the test binary, maybe an agent with real skill
    // folders, so only the built program looks. Its tests give the places themselves.
    if cfg!(test) {
        return None;
    }
    let starter = Starter::of_this_process();
    matches!(starter, Starter::Agent { .. })
        .then(Places::of_this_process)
        .and_then(|places| for_starter(starter, &places))
}

fn for_starter(starter: &Starter, places: &Places) -> Option<Nudge> {
    let Starter::Agent { name, .. } = starter else {
        return None;
    };
    Some(nudge(name, places))
}

/// `text` with the nudge as its last line.
pub(crate) fn append(mut text: String, nudge: Option<&Nudge>) -> String {
    if let Some(nudge) = nudge {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push('\n');
        text.push_str(&nudge.line);
        text.push('\n');
    }
    text
}

fn nudge(agent: &str, places: &Places) -> Nudge {
    let known = known(agent);
    let found = known.as_ref().and_then(|(has, _)| has(places));
    let (state, line) = match (found, known) {
        (Some(true), _) => (
            Found::Installed,
            format!("{agent} has the fastgate skill: {LOAD}."),
        ),
        (Some(false), Some((_, install))) => (
            Found::Missing,
            format!("{agent} lacks the fastgate skill. Ask the user to install it: {install}"),
        ),
        _ => (
            Found::Unknown,
            format!(
                "If {agent} lacks the fastgate skill, ask the user to install it: {NPX}. \
                 If it has it, {LOAD}."
            ),
        ),
    };
    Nudge {
        agent: agent.to_owned(),
        state,
        line,
    }
}

/// `Some(true)` when the skill is there, `Some(false)` when it is in none of the places the agent
/// reads, and `None` when a place could not be read.
type Has = fn(&Places) -> Option<bool>;

/// How one agent gets the skill: each command with what it does, in order, and what to do after
/// the last one, which is no command.
pub(crate) struct AgentInstall {
    pub(crate) agent: &'static str,
    pub(crate) steps: Vec<(&'static str, String)>,
    pub(crate) after: Option<&'static str>,
}

impl AgentInstall {
    /// The whole install on one line, as help's last line says it.
    fn line(&self) -> String {
        let commands = self.steps.iter().map(|(_, command)| command.as_str());
        let mut line = commands.collect::<Vec<_>>().join(", then ");
        if let Some(after) = self.after {
            line.push_str(&format!(", then {after}"));
        }
        line
    }
}

/// Every agent the skill installs into: the two that take it as a plugin, then every other one.
/// The help's last line and the live view's Integrations page both read this one list.
pub(crate) fn installs() -> Vec<AgentInstall> {
    vec![
        AgentInstall {
            agent: "Claude Code",
            steps: vec![
                (
                    "Add the plugin's marketplace",
                    format!("/plugin marketplace add {MARKETPLACE}"),
                ),
                ("Install the plugin", format!("/plugin install {PLUGIN}")),
            ],
            after: None,
        },
        AgentInstall {
            agent: "Codex",
            steps: vec![(
                "Add the marketplace and the plugin",
                format!("codex plugin marketplace add {MARKETPLACE} && codex plugin add {PLUGIN}"),
            )],
            after: Some("start a new thread"),
        },
        AgentInstall {
            agent: "Other agents",
            steps: vec![("Add the skill", NPX.to_owned())],
            after: None,
        },
    ]
}

/// How to find the skill of an agent whose skill folders this build knows, and how to install it.
fn known(agent: &str) -> Option<(Has, String)> {
    let has: Has = match agent {
        "Claude Code" => claude_has,
        "Codex" => codex_has,
        _ => return None,
    };
    let install = installs().into_iter().find(|i| i.agent == agent)?;
    Some((has, install.line()))
}

/// Claude Code reads skills from `skills/` in its settings folder and `.claude/skills/` in the
/// project, and plugins from the record of what it installed.
fn claude_has(places: &Places) -> Option<bool> {
    let settings = places.in_home(&places.claude, ".claude")?;
    let project = places.upward().map(|d| d.join(".claude/skills"));
    let mut folders = std::iter::once(settings.join("skills")).chain(project);
    if folders.any(|folder| holds_skill(&folder)) {
        return Some(true);
    }
    let record = settings.join("plugins/installed_plugins.json");
    claude_plugin(&record, places)
}

#[derive(Deserialize)]
struct Record {
    plugins: BTreeMap<String, Vec<Install>>,
}

#[derive(Deserialize)]
struct Install {
    scope: String,
    #[serde(rename = "projectPath")]
    project: Option<PathBuf>,
}

/// Whether Claude Code's record holds the fastgate plugin for every project, or for a project at
/// or above the folder help runs in. A record in a shape this build does not know is `None`.
fn claude_plugin(record: &Path, places: &Places) -> Option<bool> {
    let text = match small_file(record) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let record: Record = serde_json::from_str(&text).ok()?;
    let ours = record
        .plugins
        .iter()
        .filter(|(name, _)| name.split('@').next() == Some(SKILL))
        .flat_map(|(_, installs)| installs);
    let applies = |install: &Install| match (install.scope.as_str(), &install.project) {
        ("user", _) => true,
        ("project" | "local", Some(project)) => places.upward().any(|d| d == project),
        _ => false,
    };
    Some(ours.into_iter().any(applies))
}

/// Codex reads skills from `skills/` in its settings folder, `.agents/skills/` in the home and in
/// the project, and plugins from `plugins/cache/<marketplace>/<plugin>/<version>/`.
fn codex_has(places: &Places) -> Option<bool> {
    let settings = places.in_home(&places.codex, ".codex")?;
    let home = places.home.as_ref()?;
    let project = places.upward().map(|d| d.join(".agents/skills"));
    let mut folders = [settings.join("skills"), home.join(".agents/skills")]
        .into_iter()
        .chain(project);
    if folders.any(|folder| holds_skill(&folder)) {
        return Some(true);
    }
    codex_plugin(&settings.join("plugins/cache"))
}

fn codex_plugin(cache: &Path) -> Option<bool> {
    for marketplace in entries(cache)? {
        for version in entries(&marketplace.join(SKILL))? {
            if holds_skill(&version.join("skills")) {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// The entries of `folder`: none when it is missing, `None` when it cannot be read.
fn entries(folder: &Path) -> Option<Vec<PathBuf>> {
    match std::fs::read_dir(folder) {
        Ok(read) => Some(read.flatten().map(|entry| entry.path()).collect()),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Some(Vec::new())
        }
        Err(_) => None,
    }
}

/// The most of a plugin record help reads. A record this long is not one this build knows.
const RECORD_LIMIT: u64 = 4 << 20;

/// The text of a plain file of at most [`RECORD_LIMIT`] bytes, followed through links. Anything
/// else is an error, so a pipe or a device never holds help up.
fn small_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() || meta.len() > RECORD_LIMIT {
        return Err(std::io::Error::other("not a plugin record"));
    }
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(RECORD_LIMIT)
        .read_to_string(&mut text)?;
    Ok(text)
}

fn holds_skill(folder: &Path) -> bool {
    folder.join(SKILL).join("SKILL.md").is_file()
}

#[cfg(test)]
mod tests;
