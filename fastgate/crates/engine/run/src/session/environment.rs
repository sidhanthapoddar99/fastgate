//! Workload inputs shared by the cache lookup and the launcher.

use super::Share;
use crate::language::Languages;
use crate::process::Launcher;
use fastgate_base::env::{fixed_locale, fold_name, is_locale_name};
use fastgate_base::search_path;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::session_environment::Filtered;
use fastgate_workspace::config::{Config, Run};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Whether fastgate's fixed `LC_ALL` must be dropped for a workload because its own `env` sets
/// another locale variable (`LANG`, `LANGUAGE`, or `LC_*`) without setting `LC_ALL` and
/// `[cache] pass-env` does not list `LC_ALL`.
pub(super) fn drops_fixed_locale(own: &BTreeMap<String, String>, pass_env: &[String]) -> bool {
    hides_locale(own, pass_env, own.keys())
}

/// Whether fastgate's fixed `LC_ALL` would hide a locale variable among `asked`, when neither
/// `configured` nor `pass_env` names `LC_ALL` itself.
fn hides_locale<'a>(
    configured: &BTreeMap<String, String>,
    pass_env: &[String],
    mut asked: impl Iterator<Item = &'a String>,
) -> bool {
    fixed_locale().is_some()
        && !configured
            .keys()
            .chain(pass_env)
            .any(|name| fold_name(name.clone()) == "LC_ALL")
        && asked.any(|name| is_locale_name(&fold_name(name.clone())))
}

/// The variables fastgate sets for a workload over its own: the lease's, the configured ones, the
/// run's folder, the fixed locale when fastgate's process kept another for a different boundary,
/// and the tidied `PATH`. They are the same whether the run reuses passes or not.
pub(super) fn run(
    root: &Path,
    staging: &Path,
    run: &Run,
    share: &dyn Share,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<_, _> = share.lease_env().iter().cloned().collect();
    let filtered = Filtered::of(&run.pass_env, &run.strip_session_env);
    apply_fixed_locale(&mut env, &run.env, &run.pass_env, &filtered);
    env.extend(run.env.clone());
    env.insert(
        fastgate_base::env::RUN_DIR_ENV.into(),
        staging.to_string_lossy().into_owned(),
    );
    // A path that cannot be tidied stays as it is inherited, and then no key can hold it.
    let _ = tidy_path(root, &mut env);
    env
}

/// Sets fastgate's fixed `LC_ALL` when the process kept another locale for a different boundary
/// and this workload does not choose a locale of its own.
fn apply_fixed_locale(
    env: &mut BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
    pass_env: &[String],
    filtered: &Filtered,
) {
    if let Some(want) = filtered.locale
        && !drops_fixed_locale(own, pass_env)
        && !own.keys().any(|name| fold_name(name.clone()) == "LC_ALL")
    {
        env.insert("LC_ALL".to_owned(), want.to_owned());
    }
}

/// One warning for the folders of fastgate's own `PATH` inside the checkout that every workload
/// goes without, such as a virtual environment at `<project>/.env`. A folder outside it, such as
/// a credential tool's own, is left out on purpose, so it goes unsaid.
pub(super) fn hidden_warning(root: &Path) -> Option<Diagnostic> {
    let search = std::env::var_os("PATH")?;
    let said: Vec<String> = (search_path::hidden(root, &search).iter())
        .filter(|folder| root.join(folder).starts_with(root))
        .map(|folder| search_path::left_out(folder))
        .collect();
    (!said.is_empty()).then(|| {
        let what = said.join("; ");
        let rename = search_path::RENAME;
        Diagnostic::warning(
            &code::CANNOT_START,
            format!("{what}. Programs there are not found. {rename}"),
        )
        .about("PATH")
    })
}

/// Refuses a workload whose own `env` is `own` when tidying `PATH` changes which of `names` it
/// starts from `cwd`, because quietly running another copy is a wrong environment.
pub(super) fn refuse_hidden(
    (root, cwd): (&Path, &Path),
    own: &BTreeMap<String, String>,
    names: impl IntoIterator<Item = impl AsRef<str>>,
) -> fastgate_diag::Result<()> {
    let mut refused = names
        .into_iter()
        .filter_map(|name| search_path::refused((root, cwd), own, name.as_ref()));
    match refused.next() {
        Some(why) => Err(Diagnostic::error(&code::CANNOT_START, why).boxed()),
        None => Ok(()),
    }
}

/// Sets the tidied `PATH` in `env`, from the one it holds or fastgate's own. A workload with no
/// `PATH` at all still gets none.
fn tidy_path(root: &Path, env: &mut BTreeMap<String, String>) -> Result<(), &'static str> {
    let name = env
        .keys()
        .find(|name| fold_name((*name).clone()) == "PATH")
        .cloned()
        .unwrap_or_else(|| "PATH".to_owned());
    if let Some(search) = search_path::of(env.get(&name)) {
        env.insert(name, search_path::tidied(root, &search)?);
    }
    Ok(())
}

/// Everything a workload sees: fastgate's variables under the configured ones, without the fixed
/// `LC_ALL` that the target's `own` locale replaces. An error says why it cannot be keyed, such as
/// a variable that is not UTF-8.
pub(super) fn kept(
    root: &Path,
    configured: BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
    (pass_env, strip_session_env): (&[String], &[String]),
) -> Result<BTreeMap<String, String>, String> {
    kept_for(root, (configured, own), (pass_env, strip_session_env), None)
}

/// [`kept`] for a question to a tool that reads only the variables `reads` names, or every one
/// when `reads` is `None`. A variable that is not UTF-8 is left out when the tool cannot read it:
/// its name is not text, so it is none of the names a tool reads, or `reads` does not name it.
/// Only one the tool reads is an error, because the tool's answer could depend on it.
pub(super) fn kept_for(
    root: &Path,
    (configured, own): (BTreeMap<String, String>, &BTreeMap<String, String>),
    (pass_env, strip_session_env): (&[String], &[String]),
    reads: Option<&dyn Fn(&str) -> bool>,
) -> Result<BTreeMap<String, String>, String> {
    let filtered = Filtered::of(pass_env, strip_session_env);
    let drop_lc_all = drops_fixed_locale(own, pass_env);
    let git = git_local().map_err(|d| d.cause.clone())?;
    let mut env = BTreeMap::new();
    for (raw_name, value) in std::env::vars_os() {
        if filtered.gone.iter().any(|gone| gone == &raw_name) {
            continue;
        }
        let Ok(name) = raw_name.into_string().map(fold_name) else {
            if reads.is_some() {
                continue;
            }
            return Err("the name of a variable is not valid UTF-8".into());
        };
        if (drop_lc_all && name == "LC_ALL") || is_git_local(git, &name) {
            continue;
        }
        match value.into_string() {
            Ok(value) => {
                env.insert(name, value);
            }
            Err(_) if reads.is_some_and(|reads| !reads(&name)) => {}
            Err(_) => return Err(format!("the variable `{name}` is not valid UTF-8")),
        }
    }
    apply_fixed_locale(&mut env, own, pass_env, &filtered);
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fold_name(name), value)),
    );
    tidy_path(root, &mut env)?;
    Ok(env)
}

/// The project-wide strict environment for native checks, including the language tool names
/// that tests inherit. A native check has no test group's own overrides.
pub fn strict_check_environment(
    languages: &Languages<'_>,
    root: &Path,
    config: &Config,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    strict(
        languages,
        root,
        &BTreeMap::new(),
        (&config.pass_env, &config.strip_session_env),
        BTreeMap::new(),
    )
}

/// The environment a workload sees in strict mode (`[cache] env-mode = "strict"`), and a target is
/// keyed by: `configured` over fastgate's own variables that the built-in tool list, `pass-env` or
/// a language names, with a tidied `PATH`. Everything else is absent from the test and its pass
/// key. `own` is the workload's own `env`, which `configured` holds.
pub(crate) fn strict(
    languages: &Languages<'_>,
    root: &Path,
    own: &BTreeMap<String, String>,
    (pass_env, strip_session_env): (&[String], &[String]),
    configured: BTreeMap<String, String>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let keeps = fastgate_base::env::is_strict_tool_name;
    let filtered = Filtered::of(pass_env, strip_session_env);
    let drop_lc_all =
        drops_fixed_locale(own, pass_env) || hides_locale(&configured, pass_env, pass_env.iter());
    let named: BTreeSet<String> = languages
        .inherited_env()
        .map(str::to_owned)
        .chain(pass_env.iter().cloned())
        .map(fold_name)
        .collect();
    let git = git_local()?;
    let mut env = BTreeMap::new();
    for (raw_name, value) in std::env::vars_os() {
        if filtered.gone.iter().any(|gone| gone == &raw_name) {
            continue;
        }
        let Ok(name) = raw_name.into_string().map(fold_name) else {
            continue;
        };
        let dropped = (drop_lc_all && name == "LC_ALL") || is_git_local(git, &name);
        if dropped || !(named.contains(&name) || keeps(&name)) {
            continue;
        }
        let value = value.into_string().map_err(|_| {
            Diagnostic::error(&code::CANNOT_START, format!("{name} is not valid UTF-8"))
        })?;
        env.insert(name, value);
    }
    apply_fixed_locale(&mut env, own, pass_env, &filtered);
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fold_name(name), value)),
    );
    let search = search_path::of(env.get("PATH"))
        .or_else(fastgate_base::env::default_path)
        .ok_or_else(|| Diagnostic::error(&code::CANNOT_START, "PATH is not set"))?;
    let search = search_path::tidied(root, &search)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    env.insert("PATH".into(), search);
    Ok(env)
}

/// fastgate's own variables that a workload whose own `env` is `own` does not inherit: session
/// variables kept for another boundary or removed for this one, the fixed `LC_ALL` its own locale
/// replaces, and git's local variables. A value the workload's own `env` sets still reaches it,
/// because only the inherited one is removed.
pub(super) fn removed(
    own: &BTreeMap<String, String>,
    (pass_env, strip_session_env): (&[String], &[String]),
) -> fastgate_diag::Result<Vec<String>> {
    let filtered = Filtered::of(pass_env, strip_session_env);
    let mut names: BTreeSet<String> = filtered
        .gone
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .collect();
    if drops_fixed_locale(own, pass_env) {
        names.insert("LC_ALL".to_owned());
    }
    names.extend(git_local()?.iter().cloned());
    Ok(names.into_iter().collect())
}

/// git's local variables, as the installed git lists them: `GIT_DIR`, `GIT_WORK_TREE`,
/// `GIT_INDEX_FILE`, the config ones and the rest. A workload never inherits one, because a hook,
/// `git bisect run` or `git rebase --exec` sets them for the caller's repository, and a test's
/// `git init` under an inherited `GIT_DIR` rewrites that repository's config.
fn git_local() -> fastgate_diag::Result<&'static [String]> {
    fastgate_workspace::git::workload_vars()
}

fn is_git_local(git: &[String], name: &str) -> bool {
    git.iter().any(|local| *local == name)
}

/// Gives `launcher` what every workload of the run starts with.
pub(super) fn equipped(
    launcher: Launcher,
    (config, languages): (&Config, &Languages<'_>),
    share: &dyn Share,
    run: &Run,
) -> fastgate_diag::Result<Launcher> {
    Ok(launcher
        .with_unexported_env(languages.unexported_env())
        .with_removed_env(removed(&run.env, (&run.pass_env, &run.strip_session_env))?)
        .with_own_env(&run.env)
        .with_isolated_environment(config.strict_env)
        .with_share(share, run.timeout)
        .with_unit_evidence(share.unit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fastgate's own `LC_ALL` goes when a workload names another locale variable, because it would
    /// hide that one, and stays when anybody says what `LC_ALL` is.
    #[test]
    fn the_fixed_locale_gives_way_to_another_locale_unless_lc_all_is_named() {
        let fixed = fixed_locale().is_some();
        for (own, pass_env, drops, drops_for_passed) in [
            (&["LANG"][..], &[][..], true, false),
            (&["LC_TIME"], &["FOO"], true, false),
            (&["LANG"], &["LC_ALL"], false, false),
            (&["LANG", "LC_ALL"], &[], false, false),
            (&["FOO"], &["LANG"], false, true),
            (&["FOO"], &["LANG", "LC_ALL"], false, false),
            (&["LC_ALL"], &["LANG"], false, false),
            (&[], &[], false, false),
        ] {
            let named = format!("{own:?} with {pass_env:?}");
            let own = own.iter().map(|name| ((*name).to_owned(), "x".to_owned()));
            let own: BTreeMap<_, _> = own.collect();
            let pass_env: Vec<_> = pass_env.iter().map(|name| (*name).to_owned()).collect();
            assert_eq!(
                drops_fixed_locale(&own, &pass_env),
                fixed && drops,
                "{named}"
            );
            let passed = hides_locale(&own, &pass_env, pass_env.iter());
            assert_eq!(passed, fixed && drops_for_passed, "{named}, passed on");
        }
    }
}
