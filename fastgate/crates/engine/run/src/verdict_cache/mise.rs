//! What mise does around the tools of a target behind its shims: it sets variables, and it may start
//! another program in place of a command. A shim is the same file whatever it does. The config files
//! that decide it can lie above the checkout or in the user's settings, and can name other files with
//! variables, such as a `.env`. So where a program of the target is a shim, mise lists its config
//! files. Only when one of them lets it set variables is it asked for them, as a `wrap` is: their
//! values go into one digest and nowhere else. Fastgate never opens a file with variables.

mod once;

use super::Unkeyable;
use super::apart::{Apart, Before};
use super::inside::{Inside, Launch, Says, Under};
use super::snapshot::Reader;
use super::tools::Answers;
use super::wrappers::Wrappers;
use fastgate_base::path::AskedPaths;
use fastgate_cache::declared::{MiseConfig, RunInputs, Unasked, Which, lists_folders};
use fastgate_cache::ordinary::text_digest;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The name of the fact that a key holds of what mise sets.
pub(super) const FACT: &str = "the variables that mise sets";
/// The name of the fact that holds the version of each tool that mise uses.
pub(super) const TOOLS: &str = "the tools that mise uses";
/// Every version of these has its programs in one folder, and a variable says which one starts.
const IN_ONE_FOLDER: [&str; 2] = ["rust", "core:rust"];

/// The environment that counts for a question and the whole one.
type Launched<'a> = (&'a [(OsString, OsString)], &'a BTreeMap<String, String>);

/// Where programs of a target start, and each mise that the search for one of them led to. The
/// targets of a look share the answers of mise, but what it does counts only for a target that it
/// starts something for, so no key depends on what else a run asks for.
pub(super) struct Place<'a> {
    cwd: &'a Path,
    launch: Launched<'a>,
    mises: Mutex<BTreeSet<PathBuf>>,
}

/// The questions to the version managers of one [`Place`].
pub(super) struct Asks<'a> {
    pub(super) which: Box<Which<'a>>,
    pub(super) unasked: Box<Unasked<'a>>,
}

impl<'a> Place<'a> {
    fn new(cwd: &'a Path, launch: Launched<'a>) -> Self {
        let mises = Mutex::default();
        Self { cwd, launch, mises }
    }

    /// Asks a version manager which file it starts here. `answers` asks each question once for all
    /// targets of a run.
    pub(super) fn asks(&'a self, answers: &'a Answers) -> Asks<'a> {
        Asks {
            which: Box::new(move |manager, name| {
                if lists_folders(manager) {
                    self.mises().insert(manager.to_owned());
                }
                answers.choice((manager, name), self.cwd, self.launch)
            }),
            unasked: Box::new(move |manager, name| {
                answers.is_first((manager, name), self.cwd, self.launch.0)
            }),
        }
    }

    fn mises(&self) -> std::sync::MutexGuard<'_, BTreeSet<PathBuf>> {
        self.mises.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// [`Place::asks`] of each of `places`, in their order.
pub(super) fn all_ask<'a>(places: &'a [Place<'a>], answers: &'a Answers) -> Vec<Asks<'a>> {
    places.iter().map(|place| place.asks(answers)).collect()
}

/// Where the programs of a target start.
pub(super) struct Places<'a> {
    pub(super) own: Place<'a>,
    /// The project's folder, for each step that starts apart.
    pub(super) apart: Vec<Place<'a>>,
    /// Where each program before a `wrap` starts.
    pub(super) before: Vec<Place<'a>>,
}

impl<'a> Places<'a> {
    pub(super) fn new(
        (cwd, launch): (&'a Path, Launched<'a>),
        (root, apart): (&'a Path, &'a [Apart]),
        before: &'a [Before<'_>],
    ) -> Self {
        let apart = (apart.iter()).map(|it| Place::new(root, (&it.effective, &it.env)));
        let before = (before.iter()).map(|it| (it.asked, &it.launch));
        let before = before.map(|(cwd, it)| Place::new(cwd, (&it.effective, &it.env)));
        Self {
            own: Place::new(cwd, launch),
            apart: apart.collect(),
            before: before.collect(),
        }
    }
}

/// What mise does around the tools of a target.
pub(super) struct ByMise {
    /// One digest of the variables that it sets in each place, when it sets some, and one of the
    /// tools that it uses there.
    pub(super) facts: Vec<(String, String)>,
    /// What a run tells of its wrappers.
    pub(super) wrapped: Option<String>,
}

impl Reader<'_> {
    /// What mise does in each of `places` where it was asked for a program, once all of them were
    /// looked up. Adds its config files to `inputs` when one of them wraps a command that `inputs`
    /// found.
    pub(super) fn by_mise(
        &self,
        (inputs, paths): (&mut RunInputs, &AskedPaths),
        places: &Places<'_>,
    ) -> Result<ByMise, Unkeyable> {
        let mut wrappers = Wrappers::of(inputs, paths);
        let (mut sets, mut tools) = (Vec::new(), Vec::new());
        let of_steps = places.apart.iter().chain(&places.before);
        for place in std::iter::once(&places.own).chain(of_steps) {
            for mise in place.mises().iter() {
                let mise = mise.to_string_lossy();
                let listed = self.answers.mise_configs(&mise, place.cwd, place.launch);
                let mut listed = match listed.map_err(Unkeyable::new)? {
                    Some(answer) => Listed::read(&answer, place.launch.1)?,
                    None => Listed::unknown(),
                };
                let folders = self.answers.mise_folders(&mise, place.cwd, place.launch);
                // One that does not tell its folders still says what it sets for each tool.
                listed.unknown |= folders.is_err();
                if wrappers.stand_in(&mise, &listed.configs) {
                    self.count_files(inputs, listed.configs.keys())?;
                }
                let versions = versions(&folders.unwrap_or_default());
                if listed.sets() {
                    let effective_cwd = match listed.cwd_sensitive() {
                        true => place.cwd.to_owned(),
                        false => self
                            .answers
                            .mise_effective_cwd(&mise, place.cwd, place.launch),
                    };
                    let removes: BTreeSet<_> = listed
                        .configs
                        .values()
                        .flat_map(|config| &config.removes)
                        .cloned()
                        .collect();
                    let decides = once::decides(
                        (&mise, &removes),
                        &effective_cwd,
                        place.launch,
                        (&listed, &versions),
                    );
                    let digest = match decides.and_then(|key| self.answers.shared_mise_env(key)) {
                        Some(digest) => digest,
                        None => {
                            let inside = self.mise_sets(
                                &mise,
                                &effective_cwd,
                                place,
                                (&listed, &removes, decides),
                            )?;
                            let digest = inside.digest(self.answers.keys(), &self.loaded.root);
                            if let Some(key) = decides {
                                self.answers.record_mise_env(key, digest.clone());
                            }
                            digest
                        }
                    };
                    sets.push(digest);
                }
                tools.push(text_digest(&versions, &self.loaded.root));
            }
        }
        // Each place stands at its own position, also one where mise sets what is set already.
        let any = sets.iter().any(Option::is_some);
        let sets: Vec<_> = sets.into_iter().map(Option::unwrap_or_default).collect();
        let sets = any.then(|| (FACT.to_owned(), sets.join(" ")));
        let tools = (!tools.is_empty()).then(|| (TOOLS.to_owned(), tools.join(" ")));
        Ok(ByMise {
            facts: sets.into_iter().chain(tools).collect(),
            wrapped: wrappers.told(),
        })
    }

    /// What `mise` sets and takes away with the config files `listed` and the deciding `cwd`.
    fn mise_sets(
        &self,
        mise: &str,
        cwd: &Path,
        place: &Place<'_>,
        (listed, removes, decides): (&Listed, &BTreeSet<String>, Option<[u8; 32]>),
    ) -> Result<Arc<Inside>, Unkeyable> {
        let words = [mise, "env", "--json"].map(str::to_owned);
        let moves = listed.moves();
        let (effective, env) = place.launch;
        let under = Under {
            wrap: &words,
            says: Says::Mise(removes),
            cwd,
            launch: &Launch {
                effective: effective.to_vec(),
                env: env.clone(),
            },
            steady: &|name| !moves || self.steady(name),
        };
        once::once(decides, || {
            self.answers.inside(&under).map_err(Unkeyable::new)
        })
    }
}

/// The version of each tool in `folders`, as its folder names it. Mise sets variables by it that no
/// config file names, such as `JAVA_HOME`, and puts each folder on the search path. The folder of
/// `java = '21'` is a link to the newest one, so where it leads counts too.
fn versions(folders: &str) -> String {
    let leads = |folder: &str| fastgate_base::path::resolve_guarded(Path::new(folder));
    let named = |folder: &str| {
        let real = leads(folder).unwrap_or_default();
        format!("{folder}\n{}\n", real.display())
    };
    folders.lines().map(named).collect()
}

/// What decides around the tools in one place.
struct Listed {
    configs: BTreeMap<PathBuf, MiseConfig>,
    /// Every file that mise lists, also those that only mise opens.
    files: Vec<PathBuf>,
    /// Whether mise takes variables from a file that is no config file, or sets one for a tool that
    /// the folder of the tool does not tell.
    variables: bool,
    /// Whether mise takes variables from a non-config file (such as `.env` or `MISE_ENV_FILE`).
    env_files: bool,
    /// Whether nobody knows the config files or the tools, so mise may set any variable.
    unknown: bool,
}

impl Listed {
    /// Of a mise that is too old to list its config files. It still says what it sets.
    fn unknown() -> Self {
        Self {
            configs: BTreeMap::new(),
            files: Vec::new(),
            variables: false,
            env_files: false,
            unknown: true,
        }
    }

    /// Reads the `answer` of `mise config ls --json`, and each config file in it. Mise lists the files
    /// that it takes variables from as well, and only it opens those.
    fn read(answer: &str, env: &BTreeMap<String, String>) -> Result<Self, Unkeyable> {
        #[derive(serde::Deserialize)]
        struct Entry {
            path: PathBuf,
            /// The tools that it names. A file with variables names none.
            #[serde(default)]
            tools: Vec<String>,
        }
        let entries: Vec<Entry> = serde_json::from_str(answer).map_err(|_| unread())?;
        let has_env_file = env.contains_key("MISE_ENV_FILE");
        let mut all = Self {
            configs: BTreeMap::new(),
            files: entries.iter().map(|entry| entry.path.clone()).collect(),
            // Not every release of mise lists that file.
            variables: has_env_file,
            env_files: has_env_file,
            unknown: false,
        };
        for Entry { path, tools } in entries {
            all.variables |= tools.iter().any(|it| IN_ONE_FOLDER.contains(&it.as_str()));
            if tools.is_empty() && !is_config(&path, env) {
                all.variables = true;
                all.env_files = true;
                continue;
            }
            // Any other config file says only versions.
            let config = match path.extension().is_some_and(|ending| ending == "toml") {
                true => MiseConfig::read(&text(&path).ok_or_else(unread)?),
                false => MiseConfig::default(),
            };
            all.configs.insert(path, config);
        }
        Ok(all)
    }

    /// Whether a variable may get another value at each start.
    fn moves(&self) -> bool {
        self.unknown || self.configs.values().any(|config| config.moves)
    }

    /// Whether mise's answer for these configs may depend on the working folder below them.
    fn cwd_sensitive(&self) -> bool {
        self.unknown || self.env_files || self.configs.values().any(|config| config.cwd_sensitive)
    }

    fn sets(&self) -> bool {
        self.variables || self.unknown || self.configs.values().any(|config| config.sets)
    }
}

/// Whether the config files listed by `mise config ls --json` are independent of the working
/// folder below them, so sibling folders without their own config files can share one answer.
pub(super) fn listed_cwd_safe(answer: &str, env: &BTreeMap<String, String>) -> bool {
    Listed::read(answer, env).is_ok_and(|listed| !listed.cwd_sensitive())
}

fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(fastgate_base::path::resolve_guarded(path)?).ok()
}

/// Whether `path` has a name by which mise finds its config files, or one that a variable gives it.
pub(super) fn is_config(path: &Path, env: &BTreeMap<String, String>) -> bool {
    let text = |name: Option<&OsStr>| name.unwrap_or_default().to_string_lossy().into_owned();
    let (file, folder) = (text(path.file_name()), path.parent().unwrap_or(path));
    let given = |ending: &str, is: &Path| {
        let of_config = |name: &str| name.starts_with("MISE_") && name.ends_with(ending);
        let mut values = env.iter().filter(|(name, _)| of_config(name));
        values.any(|(_, value)| value.split(':').any(|part| Path::new(part) == is))
    };
    // A folder with config files of mise.
    let holds = |folder: &Path| {
        let own = text(folder.file_name());
        own.trim_start_matches('.') == "mise" || given("CONFIG_DIR", folder)
    };
    let own = file.trim_start_matches('.');
    let named = given("CONFIG_FILE", path) || given("CONFIG_FILENAMES", Path::new(&file));
    named
        || own == "tool-versions"
        || own.ends_with(".toml")
            && (own.starts_with("mise.")
                || own.starts_with("config.") && holds(folder)
                || text(folder.file_name()) == "conf.d" && folder.parent().is_some_and(holds))
}

pub(super) fn unread() -> Unkeyable {
    Unkeyable::new("the config files of mise could not be read".into())
}

#[cfg(test)]
mod tests {
    use super::{Listed, is_config};
    use std::collections::BTreeMap;
    use std::path::Path;

    /// Neither file is there, so a look that opened one would fail.
    #[test]
    fn a_file_with_variables_is_a_sign_and_is_never_opened() {
        let none = BTreeMap::new();
        let read = |answer: &str, env| Listed::read(answer, env).map(|listed| listed.sets());
        assert_eq!(read("[]", &none).ok(), Some(false));
        let versions = "[{\"path\": \"/none/.nvmrc\", \"tools\": [\"node\"]}]";
        assert_eq!(read(versions, &none).ok(), Some(false));
        let variables = "[{\"path\": \"/none/.env\", \"tools\": []}]";
        assert_eq!(read(variables, &none).ok(), Some(true));
        let by_name = BTreeMap::from([("MISE_ENV_FILE".to_owned(), ".env".to_owned())]);
        assert_eq!(read("[]", &by_name).ok(), Some(true));
        assert!(read("[{\"path\": \"/none/mise.toml\"}]", &none).is_err());
    }

    #[test]
    fn a_file_is_opened_only_when_mise_finds_its_config_by_that_name() {
        let given = [
            ("MISE_CONFIG_DIR", "/c"),
            ("MISE_GLOBAL_CONFIG_FILE", "/g/all.toml"),
            ("MISE_ENV_FILE", "vars.toml"),
        ];
        let env: BTreeMap<_, _> = given.map(|(a, b)| (a.to_owned(), b.to_owned())).into();
        for config in [
            "/p/mise.toml",
            "/p/.mise.local.toml",
            "/p/.config/mise/config.toml",
            "/p/.mise/config.ci.toml",
            "/p/mise/conf.d/a.toml",
            "/p/.tool-versions",
            "/c/config.toml",
            "/c/conf.d/a.toml",
            "/g/all.toml",
        ] {
            assert!(is_config(Path::new(config), &env), "{config}");
        }
        for other in [
            "/p/.env",
            "/p/vars.toml",
            "/p/config.toml",
            "/p/conf.d/a.toml",
            "/p/mise.env",
            "/p/mise/vars.toml",
            "/c/vars.env",
            "/c/a.json",
        ] {
            assert!(!is_config(Path::new(other), &env), "{other}");
        }
    }
}
