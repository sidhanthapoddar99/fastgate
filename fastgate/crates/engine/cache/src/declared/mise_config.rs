//! What a config file of mise says that a pass has to know: which commands it wraps, and whether mise
//! may set variables by it. A shim sets them only inside itself, where no key can see them.

use std::collections::BTreeSet;
use toml::{Table, Value};

/// The keys of a config file by which mise sets no variable for a tool. Every other key may, also one
/// that a later release of mise adds.
const SETS_NONE: [&str; 30] = [
    "_",
    "alias",
    "bootstrap",
    "deps",
    "doctor",
    "dotfile_groups",
    "dotfiles",
    "experimental_monorepo_root",
    "history",
    "hooks",
    "min_version",
    "monorepo",
    "monorepo_root",
    "oci",
    "plugins",
    "redactions",
    "secrets",
    "settings",
    "shell_alias",
    "skills",
    "task",
    "task_config",
    "task_templates",
    "tasks",
    "tool_alias",
    "tool_config",
    "tools",
    "vars",
    "watch_files",
    "wrappers",
];

/// The keys whose variables are the same at each start, unless a value or `[vars]` says otherwise.
const STEADY: [&str; 4] = ["dotenv", "env", "env_file", "env_path"];

/// The settings by which mise sets a variable, spelled with `_` for each level.
const SETTINGS: [&str; 5] = [
    "dotnet_cli",
    "env_file",
    "go_set_",
    "python_uv_venv",
    "python_venv",
];

/// The directives below `_` that only read a file, name a folder or name a Python environment.
const READS: [&str; 3] = ["file", "path", "python"];

/// What one config file says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MiseConfig {
    /// The commands that it puts another program in place of.
    pub wraps: Vec<String>,
    /// Whether mise may set a variable by it.
    pub sets: bool,
    /// Whether such a variable may get another value at each start.
    pub moves: bool,
    /// The variables that it takes away. Mise does not tell them when asked for its variables.
    pub removes: BTreeSet<String>,
}

impl MiseConfig {
    /// Reads the `text` of a config file. One that is not TOML may say anything.
    pub fn read(text: &str) -> Self {
        let Ok(table) = toml::from_str::<Table>(text) else {
            return Self {
                sets: true,
                moves: true,
                ..Self::default()
            };
        };
        let names = table.get("wrappers").and_then(Value::as_table);
        // One table, or several of them.
        let env = table.get("env");
        let several = env.and_then(Value::as_array).into_iter().flatten();
        let all = env.into_iter().chain(several);
        let removes = (all.filter_map(Value::as_table).flatten())
            .filter(|(_, value)| value.as_bool() == Some(false))
            .map(|(name, _)| name.clone());
        Self {
            wraps: names.into_iter().flat_map(Table::keys).cloned().collect(),
            sets: sets(&table),
            moves: moves(&table),
            removes: removes.collect(),
        }
    }
}

fn sets(table: &Table) -> bool {
    let within = |key: &str| (table.get(key).and_then(Value::as_table).into_iter()).flatten();
    let venv = |(_, tool): (&String, &Value)| tool.get("virtualenv").is_some();
    let setting = |(name, value): (&String, &Value)| {
        let by = |name: String| SETTINGS.iter().any(|by| name.starts_with(by));
        match value.as_table() {
            Some(inner) => inner.keys().any(|key| by(format!("{name}_{key}"))),
            None => by(name.clone()),
        }
    };
    table.keys().any(|key| !SETS_NONE.contains(&key.as_str()))
        || within("tools").any(venv)
        || within("settings").any(setting)
}

fn moves(table: &Table) -> bool {
    let known = |key: &str| SETS_NONE.contains(&key) || STEADY.contains(&key);
    let values = ["env", "vars"].iter().filter_map(|key| table.get(*key));
    table.keys().any(|key| !known(key)) || values.into_iter().any(may_move)
}

/// Whether `value` calls a function, such as the one for the time or for a command, or starts a script
/// or a plugin.
fn may_move(value: &Value) -> bool {
    let started = |table: &Table| table.keys().any(|key| !READS.contains(&key.as_str()));
    match value {
        Value::String(text) => text.contains('('),
        Value::Array(all) => all.iter().any(may_move),
        Value::Table(table) => {
            let starts = table
                .get("_")
                .and_then(Value::as_table)
                .is_some_and(started);
            starts || table.values().any(may_move)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::MiseConfig;

    #[test]
    fn a_config_file_wraps_the_commands_of_its_table() {
        let both =
            "[tools]\nnode = '22'\n[wrappers]\nnode = 'one'\n[wrappers.cargo]\ncommand = 'two'\n";
        assert_eq!(MiseConfig::read(both).wraps, ["cargo", "node"]);
        for none in ["", "[tools]\nnode = '22'\n", "wrappers = 1\n"] {
            assert_eq!(MiseConfig::read(none), MiseConfig::default(), "{none}");
        }
    }

    #[test]
    fn only_what_can_set_a_variable_says_so() {
        for sets in [
            "[env]\nA = 'b'\n",
            "[[env]]\nA = 'b'\n",
            "env_file = '.env'\n",
            "include = ['../shared.toml']\n",
            "[daemons.db]\npreset = 'postgres'\n",
            "[a_key_of_a_later_release]\n",
            "[tools]\npython = { version = '3', virtualenv = '.venv' }\n",
            "[settings]\npython.uv_venv_auto = true\n",
            "[settings]\ngo_set_gobin = true\n",
            "[settings]\nenv_file = '.env'\n",
            "not = [toml",
        ] {
            assert!(MiseConfig::read(sets).sets, "{sets}");
        }
        for not in [
            "[tools]\nnode = { version = '22', postinstall = 'x' }\n[tasks.a]\nenv = { A = 'b' }\nrun = 'x'\n",
            "[settings]\nexperimental = true\npython.compile = false\n[vars]\na = 'b'\n",
        ] {
            assert!(!MiseConfig::read(not).sets, "{not}");
        }
    }

    #[test]
    fn a_value_moves_only_when_something_starts_for_it() {
        for steady in [
            "[env]\nA = 'b'\nN = 5\nB = '{{ config_root }}/x'\nC = '$HOME/x'\nD = false\n",
            "[env]\n_.file = 'x.env'\n_.path = ['bin']\n_.python.venv = { path = '.venv' }\n",
            "env_file = '.env'\n[settings]\npython.uv_venv_auto = true\n",
        ] {
            assert!(!MiseConfig::read(steady).moves, "{steady}");
        }
        for moves in [
            "[env]\nA = '{{ now() }}'\n",
            "[env]\nA = { value = \"{{ exec(command='date') }}\", tools = true }\n",
            "[env]\nA = '{{ vars.at }}'\n[vars]\nat = '{{ now() }}'\n",
            "[env]\n_.source = 'x.sh'\n",
            "[[env]]\n_.a-plugin = {}\n",
            "include = ['../shared.toml']\n",
            "not = [toml",
        ] {
            assert!(MiseConfig::read(moves).moves, "{moves}");
        }
    }

    #[test]
    fn a_variable_goes_by_false() {
        let read =
            MiseConfig::read("[env]\nGONE = false\nA = 'b'\nB = { value = 'c' }\nYES = true\n");
        assert_eq!(read.removes.into_iter().collect::<String>(), "GONE");
    }
}
