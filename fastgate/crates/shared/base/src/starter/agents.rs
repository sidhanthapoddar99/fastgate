//! The coding agents this build knows, and what gives each one away.

use std::ffi::OsStr;

pub(super) struct Agent {
    pub(super) name: &'static str,
    /// The programs it runs as.
    pub(super) programs: &'static [&'static str],
    /// The variables it sets for the commands it starts, each with the one value that counts, or
    /// `""` when any does. None of them is a setting that a person's own shell holds too.
    variables: &'static [(&'static str, &'static str)],
    /// Exact defaults the harness sets, which on their own identify no agent.
    shell: &'static [(&'static str, &'static str)],
}

const fn agent(
    name: &'static str,
    programs: &'static [&'static str],
    variables: &'static [(&'static str, &'static str)],
) -> Agent {
    Agent {
        name,
        programs,
        variables,
        shell: &[],
    }
}

pub(super) const AGENTS: &[Agent] = &[
    agent("Claude Code", &["claude"], &[("CLAUDECODE", "")]).with_shell(&[
        ("GIT_EDITOR", "true"),
        ("COREPACK_ENABLE_AUTO_PIN", "0"),
        ("NoDefaultCurrentDirectoryInExePath", "1"),
    ]),
    agent(
        "Codex",
        &["codex"],
        &[
            ("CODEX_THREAD_ID", ""),
            ("CODEX_CI", ""),
            ("CODEX_SANDBOX", ""),
        ],
    )
    .with_shell(&[
        ("NO_COLOR", "1"),
        ("GIT_PAGER", "cat"),
        ("GH_PAGER", "cat"),
        ("CODEX_VERSION", "0.180.0"),
        ("CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS", "1"),
    ]),
    agent("Antigravity", &["agy"], &[("ANTIGRAVITY_AGENT", "")]),
    // With another value this is a setting of its own.
    agent("Grok", &["grok"], &[("GROK_AGENT", "1")]),
    agent("Cursor", &["cursor-agent"], &[("CURSOR_AGENT", "")]),
    agent("Devin", &["devin"], &[("DEVIN_DIR", "")]),
    // `pi` is also the name of other programs.
    agent("Pi", &[], &[("PI_CODING_AGENT", "true")]),
    agent(
        "OpenCode",
        &["opencode"],
        &[("OPENCODE", ""), ("OPENCODE_CLIENT", "")],
    ),
    agent("Gemini CLI", &[], &[("GEMINI_CLI", "")]),
    agent(
        "GitHub Copilot",
        &["copilot"],
        &[("COPILOT_CLI", ""), ("COPILOT_AGENT", "")],
    ),
    agent("Amp", &["amp"], &[("AMP_CURRENT_THREAD_ID", "")]),
    agent("Cline", &[], &[("CLINE_ACTIVE", "")]),
    agent("Crush", &["crush"], &[("CRUSH", "1")]),
    agent("Goose", &["goose"], &[("GOOSE_TERMINAL", "")]),
    agent("Qwen Code", &[], &[("QWEN_CODE", "1")]),
    agent("Factory Droid", &["droid"], &[]),
    agent("Auggie", &[], &[("AUGMENT_AGENT", "")]),
    agent("Kilo Code", &[], &[("KILOCODE_FEATURE", "")]),
    agent("Junie", &[], &[("JUNIE_SHIM_PATH", "")]),
    agent("Aider", &["aider"], &[]),
];

/// The variables that several agents set to a name of their own. People use the second one for
/// other things too, so there only a known name counts.
const ANY_AGENT: &str = "AI_AGENT";
const ALSO_OTHERS: &str = "AGENT";
/// The longest name taken from [`ANY_AGENT`] as it stands.
const LONGEST: usize = 20;

impl Agent {
    const fn with_shell(mut self, defaults: &'static [(&'static str, &'static str)]) -> Self {
        self.shell = defaults;
        self
    }

    fn set_by(&self, name: &str, value: &str) -> bool {
        let counts = |wanted: &str| wanted == value || (wanted.is_empty() && !value.is_empty());
        let mut variables = self.variables.iter();
        variables.any(|(known, wanted)| *known == name && counts(wanted))
    }

    /// Whether `value`, such as `claude-code_2-1-346_agent`, is its name or its program's, with
    /// anything after a `_`.
    fn called(&self, value: &str) -> bool {
        let value = value.split('_').next().unwrap_or(value);
        let name = self.name.replace(' ', "-");
        self.programs.contains(&value) || value.eq_ignore_ascii_case(&name)
    }
}

/// The agent that `name=value` gives away. One that this build does not know has the name it gives
/// itself, so it shows up too.
fn told_by(name: &str, value: &str) -> Option<String> {
    let known = AGENTS.iter().find(|agent| match name {
        ANY_AGENT | ALSO_OTHERS => agent.called(value),
        _ => agent.set_by(name, value),
    });
    if let Some(agent) = known {
        return Some(agent.name.into());
    }
    let plain = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '-' | ' ');
    let text: String = value.chars().filter(plain).take(LONGEST).collect();
    let text = text.trim();
    (name == ANY_AGENT && !text.is_empty()).then(|| text.to_owned())
}

/// The agents that the environment names, each once.
pub(super) fn told<'a>(variables: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let mut told: Vec<String> = variables.filter_map(|(n, v)| told_by(n, v)).collect();
    told.sort_unstable();
    told.dedup();
    told
}

/// Whether an agent sets this variable only to say that it is there. Its value is no input of a
/// test, so a pass can travel from one agent to another and to a person.
pub fn is_mark(name: &OsStr, value: &OsStr) -> bool {
    let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
    name == ANY_AGENT || told_by(&name, &value).is_some()
}

/// A person or CI may set the very same value. Only remove it when this agent started
/// the command. Do not look up the starter until an exact pair matches.
pub fn is_shell_default(name: &str, value: &OsStr) -> bool {
    let Some(value) = value.to_str() else {
        return false;
    };
    AGENTS.iter().any(|agent| {
        agent.shell.contains(&(name, value))
            && matches!(super::Starter::of_this_process(), super::Starter::Agent { name, .. } if name == agent.name)
    })
}
