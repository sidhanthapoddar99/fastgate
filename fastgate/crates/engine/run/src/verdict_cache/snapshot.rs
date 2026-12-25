//! The inputs of a target at one moment, as its key holds them.

mod to_worker;
pub(super) mod unsaid;
pub(super) use to_worker::SnapshotHandoff;

use super::apart::{Apart, Before, Steps};
use super::around::{self, Beside};
use super::behind::Behind;
use super::inside::{self, Launch, Under};
use super::reach::{Allowed, Reach, followed, reach};
use super::settings::{LeftOut, Place, Seen};
use super::words::Named;
use super::{Check, Run, containers, mise, outside, python, tools};
use crate::language::{Ignored, Languages, PassInputs, TestsFrom, ToolQuery};
use fastgate_base::parallel::along;
use fastgate_cache::{
    Unkeyable,
    declared::{self, Around, Derived, Elsewhere, Listing, RunInputs, Sees, Which},
    files::Files,
    outputs::Outputs,
};
use fastgate_diag::Location;
use fastgate_reuse::table::{Language, Table};
use fastgate_reuse::whole::{Reads, looked};
use fastgate_workspace::config::{Loaded, RunKind, Step, keys::target::CacheInputs};
use fastgate_workspace::select::Pattern;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

/// Each fact's name and its value.
type Facts = Vec<(String, String)>;
/// The name of the fact that holds the state of Git, which each edit and each commit can move.
const GIT: &str = "git";
type AskTool<'a> = dyn Fn(&ToolQuery) -> Result<String, String> + 'a;

/// How long one look at the inputs may take. The first one of a large checkout reads every file.
const LIMIT: Duration = Duration::from_secs(10);

pub(super) fn until() -> Instant {
    Instant::now() + LIMIT
}

/// The commands of the hooks around each copy of the target's database, which run from the root.
pub(super) fn hooks(loaded: &Loaded, run: &fastgate_workspace::config::Run) -> Vec<Vec<String>> {
    let name = run.database.as_ref();
    let Some(database) = name.and_then(|name| loaded.project.database.get(name)) else {
        return Vec::new();
    };
    let db = &database.value;
    let hooks = [&db.before_rename, &db.after_copy, &db.before_drop];
    let commands = hooks.into_iter().flatten();
    commands.map(|hook| hook.command.value.clone()).collect()
}

/// The inputs of a target at one moment, and the facts its language named that no file holds.
pub(super) struct Snapshot {
    /// When the look began, on the clock that a change time is told by.
    pub(super) looked: (i64, i64),
    pub(super) warning: Option<String>,
    /// What a run says of each command that hides a name.
    pub(super) computed: BTreeSet<String>,
    /// What a run tells of the wrappers of mise that may stand before a program of the target.
    pub(super) wrapped: Option<String>,
    pub(super) data_note: String,
    /// Why no stored pass may answer for these inputs yet, though a run may store one.
    pub(super) draft: Option<String>,
    pub(super) test_files: Option<Vec<String>>,
    /// The build folders in the checkout that the target's tools will make.
    pub(super) unbuilt: Vec<super::build_folders::Unbuilt>,
    /// Where the target's tools write in the checkout.
    pub(super) builds: super::built_beside::Builds,
    /// Whether fastgate's own program starts under the target's `wrap`, on the files of this run and
    /// with the arguments it is given.
    pub(super) leads_back: bool,
    /// Which build gives the target its tests in this run, where that is known to matter.
    pub(super) tests_from: Option<TestsFrom>,
    /// The look at the checkout that the inputs come from.
    pub(super) files: Arc<Files>,
    /// What counts because a step names no `inputs`. The pass rests on it, and [`Self::key`], the
    /// proof of the steps, does not.
    pub(super) unsaid: Option<unsaid::Unsaid>,
    // Once a snapshot is built its inputs and facts must stay fixed for its cached digests.
    inputs: Arc<RunInputs>,
    facts: Facts,
    digest: OnceLock<String>,
    toolchain: OnceLock<String>,
    /// What the target's run may write, which counts for nothing. A walk below the checkout asks
    /// [`Outputs::prune`] of each folder before it enters it, with no file read, and
    /// [`fastgate_cache::outputs::tagged`] of a folder whose listing shows a cache tag. Shared
    /// with the watch, which asks it while the target runs.
    pub(super) outputs: Arc<Outputs>,
}

impl Snapshot {
    pub(super) fn new(
        warning: Option<String>,
        files: Arc<Files>,
        inputs: impl Into<Arc<RunInputs>>,
        facts: Facts,
        outputs: Outputs,
    ) -> Self {
        Self {
            looked: Default::default(),
            warning,
            computed: BTreeSet::new(),
            wrapped: None,
            data_note: String::new(),
            draft: None,
            test_files: None,
            unbuilt: Vec::new(),
            builds: Default::default(),
            leads_back: false,
            tests_from: None,
            files,
            unsaid: None,
            inputs: inputs.into(),
            facts,
            outputs: Arc::new(outputs),
            digest: OnceLock::new(),
            toolchain: OnceLock::new(),
        }
    }

    pub(super) fn inputs(&self) -> &RunInputs {
        &self.inputs
    }

    pub(super) fn shared_inputs(&self) -> Arc<RunInputs> {
        Arc::clone(&self.inputs)
    }

    /// The ignored files that the target's pass rests on. `None` when this process did not see them
    /// all as the pass holds them.
    pub(super) fn ignored(&self) -> Option<&fastgate_cache::files::ignored::Ignored> {
        match &self.unsaid {
            Some(unsaid) => unsaid.found.ignored.as_deref(),
            None => Some(self.inputs.whole().ignored()),
        }
    }

    pub(super) fn facts(&self) -> &[(String, String)] {
        &self.facts
    }

    /// The facts that no edit of a source file moves, such as the variables that a `wrap` sets.
    pub(super) fn beside_files(&self) -> Facts {
        let beside = self.facts.iter().filter(|(name, _)| name != GIT);
        beside.cloned().collect()
    }

    #[cfg(test)]
    pub(super) fn include(&mut self, stamp: fastgate_cache::input::InputStamp) {
        self.digest.take();
        Arc::get_mut(&mut self.inputs)
            .expect("private test inputs")
            .include([stamp]);
    }

    /// Only a fresh execution may produce new ignored outputs. A hit must confirm all inputs.
    pub(super) fn verify_unchanged(
        &self,
        after: &Self,
        outputs: Option<&mut fastgate_cache::declared::Outputs>,
        redactor: &crate::process::redact::Redactor,
        advice: &dyn Fn(&std::path::Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        self.inputs.verify_with_names(
            &after.inputs,
            outputs,
            &|path| redactor.visible_ignored(path),
            advice,
        )?;
        if self.toolchain_digest() != after.toolchain_digest() {
            return Err(Unkeyable::new(
                "the toolchain changed during the command".into(),
            ));
        }
        if let Some(image) = containers::changed(&self.facts, &after.facts) {
            return Err(Unkeyable::new(format!(
                "the image `{image}` changed during the command"
            )));
        }
        if let Some((name, _)) = self
            .facts
            .iter()
            .filter(|(name, _)| name.starts_with("resource ") || name.starts_with("recipe "))
            .find(|fact| !after.facts.contains(fact))
        {
            return Err(Unkeyable::new(format!("{name} changed during the command")));
        }
        for around in [inside::FACT, mise::FACT, mise::TOOLS] {
            let of = |facts: &Facts| -> Vec<_> {
                let of = facts.iter().filter(|fact| fact.0.ends_with(around));
                of.cloned().collect()
            };
            if of(&self.facts) != of(&after.facts) {
                let why = format!("{around} changed during the command");
                return Err(Unkeyable::new(why));
            }
        }
        if let Some(name) = self.moved_fact(after) {
            return Err(Unkeyable::new(format!(
                "{name} counts for a target that always runs, and it changed during the command"
            )));
        }
        if self.facts != after.facts {
            return Err(Unkeyable::new(
                "the packages or their test targets changed during the command".into(),
            ));
        }
        Ok(())
    }

    /// The look one process hands another: three SHA-256 hex digests joined by `:`. The first
    /// two are the [`handoff`] key: (1) every stamp with its filesystem observation, every counted
    /// file and folder name and the non-compiler facts, and (2) the compiler and Cargo version
    /// facts, so a change to only the compiler is never reported as a file change. The third adds
    /// the stamps of the folders of declared reads to (1), which move with any new name in them,
    /// even one made and removed again between the two looks.
    pub(super) fn key(&self) -> &str {
        self.digest.get_or_init(|| {
            let mut hash = Sha256::new_with_prefix(b"fastgate-snapshot-inputs-v2\0");
            self.inputs.feed_verdict_state(&mut hash);
            let inputs = self.with_facts(hash, false);
            let strict = match self.inputs.folder_stamps() {
                None => inputs.clone(),
                Some(stamps) => {
                    let mut hash = Sha256::new_with_prefix(b"fastgate-snapshot-folders-v1\0");
                    hash.update(inputs.as_bytes());
                    hash.update(stamps);
                    fastgate_base::hex::encode(hash.finalize())
                }
            };
            format!("{inputs}:{}:{strict}", self.toolchain_digest())
        })
    }

    /// The third part of [`Self::key`].
    pub(super) fn strict_inputs_digest(&self) -> &str {
        self.key().rsplit(':').next().expect("three joined digests")
    }

    // The after-snapshot only needs this part, so checking it never hashes the files.
    pub(super) fn toolchain_digest(&self) -> &str {
        self.toolchain.get_or_init(|| {
            let hash = Sha256::new_with_prefix(b"fastgate-snapshot-toolchain-v1\0");
            self.with_facts(hash, true)
        })
    }

    /// The digest of every fact.
    pub(super) fn facts_digest(&self) -> String {
        let hash = Sha256::new_with_prefix(b"fastgate-snapshot-facts-v1\0");
        format!(
            "{}:{}",
            self.with_facts(hash, false),
            self.toolchain_digest()
        )
    }

    /// The digest of `hash` with the compiler and Cargo facts, or with every other one, added.
    fn with_facts(&self, mut hash: Sha256, toolchain: bool) -> String {
        for (key, value) in &self.facts {
            if is_toolchain_fact(key) != toolchain {
                continue;
            }
            for part in [key, value] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
        }
        fastgate_base::hex::encode(hash.finalize())
    }

    pub(super) fn compiler(&self) -> Option<&str> {
        self.facts
            .iter()
            .find(|(key, _)| key == "rustc")
            .map(|(_, value)| value.as_str())
    }
}

/// The project's ignore rules, which decide which files a key counts.
fn ignore_rules(loaded: &Loaded) -> Option<(String, String)> {
    let rules = &loaded.project.fastignore;
    let digest = || fastgate_base::hex::encode(rules.digest());
    (!rules.is_empty()).then(|| (".fastignore".to_owned(), digest()))
}

/// What two looks compare at the handoff after shared steps, where the steps' own proof already
/// kept every folder's stamp: the first two parts of a [`Snapshot::key`], without the folders'
/// stamps, which move with any new name beside a read, such as a build folder a tool makes.
pub(super) fn handoff(key: &str) -> &str {
    key.match_indices(':')
        .nth(1)
        .map_or(key, |(at, _)| &key[..at])
}

fn is_toolchain_fact(key: &str) -> bool {
    matches!(key, "rustc" | "cargo")
}

/// The read-only, thread-safe view of a run that taking a snapshot reads. `Run` itself holds a
/// `Reload` box and a shadow ledger that need not be `Sync`.
#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    audit: bool,
    /// Whether the look is for a plan, which starts nothing of the project's own.
    selecting: bool,
    pub(super) loaded: &'a Loaded,
    pub(super) languages: &'a Languages<'a>,
    pub(super) answers: &'a tools::Answers,
    resources: &'a super::resources::Batch,
    /// What the look saw of the files that recipes make.
    recipes: &'a super::recipes::Contents,
    sources: &'a super::reach::Sources,
    configs: &'a [PathBuf],
    above: &'a BTreeMap<String, Vec<String>>,
    checked: &'a BTreeMap<String, Check>,
    contracts: &'a super::boundary::Contracts,
    repo: &'a fastgate_workspace::git::Repo,
    /// The project's reads table, when it has one that could be read.
    reads: Option<&'a Table>,
    /// The environment each step starts with, read once per run.
    pub(super) step_environments: &'a std::sync::Mutex<around::StepEnvironments>,
    /// What the run found after its steps, by target, for a look that a pass is keyed by. No other
    /// look reads the ignored files that only a step may read.
    pub(super) after_steps: Option<&'a BTreeMap<String, super::after_steps::IgnoredLook>>,
}

impl<'a> Run<'a> {
    pub(super) fn reader(&self) -> Reader<'_> {
        Reader {
            audit: self.audit,
            selecting: self.selecting,
            loaded: self.loaded,
            languages: self.languages,
            answers: &self.answers,
            resources: &self.resources,
            recipes: &self.recipes.contents,
            sources: &self.sources,
            configs: &self.configs,
            above: &self.above,
            checked: &self.checked,
            contracts: &self.contracts,
            repo: &self.place.repo,
            reads: self.reads.as_ref().ok().and_then(Option::as_ref),
            step_environments: &self.step_environments,
            after_steps: None,
        }
    }
}

impl Reader<'_> {
    /// Every launch of the target runs on a fresh copy of its database, so what builds and serves
    /// the copy is part of what its pass proves. `None` for a target with no database and for a
    /// check, which names none.
    fn database_fact(
        &self,
        run: &fastgate_workspace::config::Run,
        check: bool,
        moment: &Arc<Files>,
    ) -> Result<Option<(String, String)>, Unkeyable> {
        let Some(name) = run.database.as_deref().filter(|_| !check) else {
            return Ok(None);
        };
        let state = self
            .answers
            .database_state(name, moment, self.languages.databases());
        // Its state starts nothing and pulls no image, so a state that cannot be told, such as one
        // whose image Docker does not hold, leaves the target with no key by nature.
        Ok(Some((
            "database".into(),
            state.map_err(Unkeyable::keyless)?,
        )))
    }

    /// Why no pass of the target may be reused yet, because its declarations are not committed.
    ///
    /// Behind a shared step such a target has no key: its steps would owe it a proof that they
    /// left its inputs alone, and a step that writes a file which only the draft counts would then
    /// stop the run. A draft may cost a pass, never a run.
    fn draft(&self, asked: (&str, bool), stepped: bool) -> Result<Option<String>, Unkeyable> {
        match self.contracts.draft(self.loaded, self.repo, asked) {
            Some(why) if stepped => Err(Unkeyable::keyless(why)),
            draft => Ok(draft),
        }
    }

    /// The target's inputs at the moment of `listing`, which every snapshot of that moment shares
    /// across threads.
    pub(super) fn snapshot(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        listing: &Listing<'_>,
        preparation: Option<&mut Option<Unkeyable>>,
    ) -> Result<Snapshot, Unkeyable> {
        self.answers.look_at(listing.files());
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let steps = around::steps(&loaded.config, above, run);
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let prepared = loaded.config.has_prerequisites_with_above(target, above);
        let asked = asked_from(cwd, &loaded.root, prepared)?;
        let from = (cwd, asked);
        let check = self.checked.get(target);
        let draft = self.draft((target, check.is_some()), !steps.is_empty())?;
        let definition = loaded.project.target.get(target);
        // What a check tool opens is known, so nothing that its unit declares makes its key narrower.
        let declares = check.is_none()
            && definition.is_some_and(|target| target.value.cache_inputs == CacheInputs::Declared);
        let mut beside = Beside::of(loaded, run, &steps, declares)?;
        let wrapped = |wrap: &[String]| check.is_none() && !wrap.is_empty();
        if self.selecting && (wrapped(&run.wrap) || steps.iter().any(|(_, s)| wrapped(&s.wrap))) {
            return Err(Unkeyable::new(
                "its key asks what a `wrap` sets, which only a run starts".into(),
            ));
        }
        let own = match check {
            Some(_) => Own::plain(environment, launched),
            None => self.own((run, asked), (environment, launched))?,
        };
        // From here on, the environment is the one that the target's own programs get.
        let (environment, launched) = (&own.launch.effective[..], &own.launch.env);
        if check.is_some() {
            // A check tool starts nothing but itself, unlike a command.
            beside.programs = &[];
        }
        let same_place = fastgate_base::path::canonical(cwd).ok()
            == fastgate_base::path::canonical(&loaded.root).ok();
        let root_asked = super::tools::asked_from(&loaded.root, true);
        let Steps {
            apart,
            mut before,
            facts: step_facts,
        } = self.apart(
            &steps,
            (launched, same_place),
            (&beside.stepped, root_asked),
        )?;
        beside.join_steps(&apart);
        let mut started = beside.required.clone();
        if let Some(first) = run.wrap.first().filter(|_| check.is_none()) {
            started.push(first.clone());
            before.push(Before::new(first.clone(), from, own.outer.clone()));
        }
        let own_place = (asked, (environment, launched));
        let places = mise::Places::new(own_place, (root_asked, &apart), &before);
        let apart_ask = mise::all_ask(&places.apart, self.answers);
        let before_ask = mise::all_ask(&places.before, self.answers);
        let steps_elsewhere = (apart.iter().zip(&apart_ask)).map(|(step, asks)| Elsewhere {
            tools: &step.programs,
            programs: beside.programs,
            cwd: &loaded.root,
            search: &step.search,
            which: &*asks.which,
            unasked: &*asks.unasked,
        });
        let before = (before.iter().zip(&before_ask)).map(|(it, asks)| Elsewhere {
            tools: &it.program,
            programs: &[],
            cwd: it.cwd,
            search: &it.search,
            which: &*asks.which,
            unasked: &*asks.unasked,
        });
        let elsewhere: Vec<Elsewhere<'_>> = steps_elsewhere.chain(before).collect();
        let (inputs, settings) = match check {
            Some(check) => (check.inputs.clone(), Default::default()),
            None => self.with_settings(target, from, &own, listing)?,
        };
        // A command has no language, so any ignored file may be its input.
        let PassInputs {
            folders,
            build_outputs,
            build_mark,
            mut files,
            facts,
            python,
            ignored,
            warning,
            whole_reach,
            tests_from,
        } = inputs;
        let mut facts: Facts = facts.into_iter().map(Into::into).collect();
        let leads_back = own.leads_back;
        facts.extend(own.fact.map(|digest| (inside::FACT.to_owned(), digest)));
        facts.extend(step_facts);
        // The key of a target that may read any listed file in its reach needs the bytes of each.
        // The look after the run starts from this moment's own look, which the extended look of
        // the moment after extends from, so Git is asked once for every target of the moment.
        let moment = Arc::clone(listing.files());
        facts.extend(self.database_fact(run, check.is_some(), &moment)?);
        self.resources.append(
            &run.resources,
            (loaded, listing.files()),
            &mut files,
            &mut facts,
            &mut beside,
        )?;
        files.extend(settings.0);
        facts.extend(settings.1.into_iter().map(Into::into));
        let (behind, hidden) = self.behind_services(&run.resources, listing)?;
        if let Some(branch) = behind.git() {
            let state = fastgate_base::hex::encode(listing.git_state(branch)?);
            facts.push(("git behind its services".to_owned(), state));
        }
        let mut named =
            Named::of(listing.files().root(), loaded, (target, run)).files(&**listing.files());
        named.extend(behind.scripts.iter().cloned());
        let made = (loaded, self.recipes);
        super::recipes::append(target, made, &mut facts, &mut beside)?;
        let beside_it = super::behind::beside(loaded, run, &steps);
        let images = definition.map_or(&[][..], |target| &target.value.container_images);
        let images: Vec<&str> = images.iter().map(|image| image.value.as_str()).collect();
        let inspect = super::behind::inspected(run, &beside_it);
        let everything = check.is_none() && super::always_runs(loaded, target);
        let allowed = Allowed {
            containers: !images.is_empty(),
            everything,
        };
        let reach = if inspect && check.is_none() {
            self.commands(
                target,
                (beside_it, allowed),
                (launched, &apart),
                listing,
                preparation.filter(|_| !steps.is_empty()),
            )?
        } else {
            Reach::default()
        };
        if let Some(why) = super::behind::forgotten(loaded, target, &reach.words) {
            return Err(Unkeyable::keyless(why));
        }
        facts.extend(ignore_rules(loaded));
        let data_note = reach.data_note();
        // What the commands that start in the target's own context reached: its own, its hooks'
        // and those of the steps that start as it does.
        let own_reach = reach.reached_by(|entry| !apart.iter().any(|step| step.index == entry));
        facts.extend(
            reach
                .declarations
                .iter()
                .map(|(source, name)| (format!("cache.data-names:{source}"), name.clone())),
        );
        reach.count_data(listing.files().root(), &mut files, &mut facts)?;
        let computed = !reach.computed.is_empty() || !behind.computed.is_empty();
        beside.include_routes(loaded, target, computed);
        let roots = (listing.files().root(), &*loaded.root);
        beside.count_scripts(roots, &steps, &reach.unlisted)?;
        let checkout = computed || everything;
        let all = checkout || reach.needs_checkout;
        let wide = widened(listing, loaded, target, (all, whole_reach))?;
        let listing = wide.as_deref().unwrap_or(listing);
        facts.extend(super::always::facts(everything, listing)?);
        let auto = definition.is_some_and(|target| target.value.cache_inputs == CacheInputs::Auto);
        let table = self.reads.filter(|_| check.is_none() && auto);
        // A table can add reads, never remove lane inputs.
        let spoken = table.and_then(|table| table_reads(table, target, run));
        if let Some(read) = spoken {
            counted(read, loaded, (&mut beside, &mut facts))?;
        }
        let alone = || {
            let ask = || listing.alone(&loaded.project, ([target], whole_reach), until());
            (!checkout).then(ask).transpose()
        };
        if check.is_none()
            && run.kind.suite().is_some()
            && let Some(extra) =
                super::suites::inputs(run, (listing, alone), environment, python.as_deref())
        {
            files.extend(extra);
        }
        let test_files = super::suites::selected(run, listing, &mut files, &mut facts)?;
        let asks = places.own.asks(self.answers);
        let mut request = declared::Request {
            root: &loaded.root,
            cwd,
            compiled: &loaded.compiled,
            targets: [target].into(),
            tools: &beside.required,
            configs: self.configs,
            search: &declared::search(environment),
            project: &loaded.project,
            around: Around {
                programs: beside.programs,
                reads: &beside.reads,
                made: &beside.made,
                made_beside: &around::made_beside(loaded, target),
                scripts: &beside.scripts,
                outputs: &build_outputs,
                which: Some(&*asks.which),
                unasked: Some(&*asks.unasked),
                opens: check.map(|check| &check.opens),
                reach_all: whole_reach,
                own: check.is_none() && !checkout,
                elsewhere: &elsewhere,
            },
            over: match ignored {
                _ if computed || everything => Sees::Everything,
                Ignored::Everything => Sees::Everything,
                Ignored::OwnPackages => Sees::Folders,
            },
        };
        let derived = Derived {
            folders: &folders,
            files: &files,
            named: &named,
        };
        let mut inputs = declared::collect_shared_verdict(&request, &derived, listing, until())?;
        if inspect {
            let place = python::Place {
                inventory: inputs.whole(),
                files: listing.files(),
                cwd,
                asked,
                search: request.search,
                env: launched,
                which: &*asks.which,
                paths: listing.paths(),
            };
            let ask =
                |query: &ToolQuery| self.answers.ask(&moved(query, from), environment, launched);
            facts.extend(
                python
                    .map(|home| place.packages(&home, until()))
                    .transpose()?,
            );
            if check.is_none() {
                let reached = (&place, &started[..], &ask as &AskTool<'_>);
                facts.extend(self.reached(run, (&reach, &own_reach), reached, listing)?);
                let stepped = (&apart[..], &apart_ask[..]);
                let around = (&place, root_asked, &images[..]);
                facts.extend(self.found_by_steps(stepped, around, &reach)?);
            }
        }
        let by_mise = self.by_mise((&mut inputs, listing.paths()), &places)?;
        facts.extend(by_mise.facts);
        let images = (&images[..], asked);
        let launch = (environment, launched);
        facts.extend(self.image_facts(target, (&steps, &apart), images, &own_reach, launch)?);
        let outputs = listing.outputs(&request)?;
        let builds = super::built_beside::Builds::of(&run.kind, outputs.roots());
        let inputs = if check.is_none() {
            let sources = (!computed).then_some(&reach.sources);
            scope(inputs, &request, target, listing, &outputs, sources)?
        } else {
            fastgate_base::trace::record_input_snapshot();
            Arc::new(inputs)
        };
        let mut snapshot = Snapshot::new(warning, moment, inputs, facts, outputs);
        if let Some(after) = self.after_steps {
            request.over = Sees::Everything;
            let known = snapshot.inputs.whole().ignored();
            let after = after.get(target);
            snapshot.unsaid = unsaid::Unsaid::of(&steps, (&request, known), listing, after);
        }
        snapshot.looked = listing.began();
        snapshot.data_note = data_note;
        snapshot.draft = draft;
        snapshot.computed = reach.computed.iter().map(super::behind::hidden).collect();
        snapshot.computed.extend(hidden);
        snapshot.wrapped = by_mise.wrapped;
        snapshot.test_files = test_files;
        snapshot.leads_back = leads_back;
        snapshot.tests_from = tests_from;
        snapshot.builds = builds;
        snapshot.unbuilt = super::build_folders::absent(
            &build_outputs,
            build_mark.as_ref(),
            listing.files().root(),
        );
        Ok(snapshot)
    }

    fn image_facts(
        &self,
        target: &str,
        (steps, apart): (&[(&str, &Step)], &[Apart]),
        (images, asked): (&[&str], &Path),
        own: &Reach,
        (environment, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Facts, Unkeyable> {
        if images.is_empty() && self.loaded.config.runs[target].resources.is_empty() {
            return Ok(Vec::new());
        }
        let config = &self.loaded.config;
        let root = &self.loaded.root;
        // The declared images are always asked in the target's own context: of the engines its
        // own commands name, or of the plain engine when they name none, because its tests can
        // start their containers themselves. A step's words only add the engines they name, so a
        // step never takes a declared image out of the key.
        let target_only = own.reached_by(|entry| entry >= steps.len());
        let mut engines = containers::or_plain(&target_only.engines);
        engines.extend(&own.engines);
        let mut facts = containers::images(images, &engines, asked, &|query| {
            let limit = containers::LIMIT;
            self.answers.ask_within(query, environment, launched, limit)
        })?;
        facts.extend(
            crate::session::go_flags::image_inputs(
                self.languages,
                (root, asked),
                config,
                target,
                launched,
                steps,
                &|name| apart.iter().find(|it| it.name == name).map(|it| &*it.env),
            )
            .map_err(Unkeyable::new)?,
        );
        Ok(facts)
    }

    /// What the language says of the target, with the settings of its test tool that its boundary
    /// leaves out: the files that count, and the facts. The language waits for the tool, and the
    /// settings can be hundreds of files, so both go on at once. A lint or a type check does not come
    /// here, because it says itself which settings it reads.
    fn with_settings(
        &self,
        target: &str,
        from: (&Path, &Path),
        own: &Own,
        listing: &Listing<'_>,
    ) -> Result<(PassInputs, LeftOut), Unkeyable> {
        let place = Place::of(self.languages, (self.loaded, &self.repo.prefix), target);
        let place = place.filter(Place::has_tool);
        let settings = || {
            let (files, texts) = (&**listing.files(), &self.sources.texts);
            let left_out = |place: &Place<'_>| place.left_out(&Seen { files, texts });
            place.as_ref().map(left_out).unwrap_or_default()
        };
        let derived = || self.derived(target, from, own, listing);
        let (derived, settings) = match place.is_some() {
            true => along(derived, settings),
            false => (derived(), settings()),
        };
        Ok((derived?.unwrap_or_default(), settings))
    }

    /// The scripts behind the commands of `services` and of those that they depend on, and what a
    /// person hears of the names that these hide.
    fn behind_services(
        &self,
        services: &[String],
        listing: &Listing<'_>,
    ) -> Result<(Behind, Vec<String>), Unkeyable> {
        let (mut all, mut told) = (Behind::default(), Vec::new());
        let env = crate::resource_command::environment();
        for name in super::behind::with_depended(self.loaded, services) {
            let behind = self.behind_service(&name, &env, listing)?;
            let shown = self.loaded.shown(&name);
            told.extend(behind.told(&format!("the service `{shown}`")));
            all.join(behind);
        }
        Ok((all, told))
    }

    fn behind_service(
        &self,
        name: &str,
        env: &BTreeMap<String, String>,
        listing: &Listing<'_>,
    ) -> Result<Behind, Unkeyable> {
        let commands = || {
            let commands = super::behind::of_resource(self.loaded, name).into_iter();
            commands.map(|(folder, words)| (folder, words, env))
        };
        let said = self.loaded.project.resource[name].value.says_reads();
        let files = listing.files();
        let found = followed(self.sources, &**files, commands());
        if found.needs_checkout
            && let Some(all) = listing.checkout(until())?
        {
            let found = followed(self.sources, &**all.files(), commands());
            let whole = |path: &Path| all.files().root().join(path);
            return Ok(Behind::of(found.limited(said), whole));
        }
        Ok(Behind::of(found.limited(said), |path| {
            files.root().join(path)
        }))
    }

    /// Find computed launches before deciding how much of the checkout to count.
    fn commands(
        &self,
        target: &str,
        (beside_it, allowed): (Vec<Vec<String>>, Allowed),
        (env, apart): (&BTreeMap<String, String>, &[Apart]),
        listing: &Listing<'_>,
        mut preparation: Option<&mut Option<Unkeyable>>,
    ) -> Result<Reach, Unkeyable> {
        let run = &self.loaded.config.runs[target];
        let said = super::behind::says_reads(self.loaded, target);
        let mut own = super::behind::own_words(run);
        if let RunKind::PerFile(per_file) = &run.kind {
            let matcher = per_file.matcher().map_err(Unkeyable::new)?;
            own.extend(
                listing
                    .inventory()
                    .iter()
                    .filter(|path| matcher.is_match(path))
                    .cloned(),
            );
        }
        let cwd = run.cwd.as_deref().unwrap_or(listing.root());
        let cwd = fastgate_base::path::canonical(cwd).unwrap_or_else(|_| cwd.into());
        let root = listing.root();
        // A step reads its words in the environment it starts with.
        let env_of = |index: usize| {
            let step = apart.iter().find(|step| step.index == index);
            step.map_or(env, |step| &*step.env)
        };
        let beside_it = beside_it
            .into_iter()
            .enumerate()
            .map(|(index, words)| (root.to_owned(), words, env_of(index)));
        let commands = beside_it.chain([(cwd, own, env)]);
        let found = reach(
            self.sources,
            &**listing.files(),
            allowed,
            commands.clone(),
            preparation.as_deref_mut(),
        )?;
        if found.needs_checkout
            && let Some(all) = listing.checkout(until())?
        {
            let mut complete = reach(self.sources, &**all.files(), allowed, commands, preparation)?;
            // The full scan revisits every command. Only it can tell an
            // omitted row from an unresolved launch. Use this same listing
            // for the key so the resolved sources keep their revisions.
            complete.needs_checkout = true;
            return Ok(complete.limited(said));
        }
        Ok(found.limited(said))
    }

    fn reached(
        &self,
        run: &fastgate_workspace::config::Run,
        (reach, own): (&Reach, &Reach),
        (place, required, ask): (&python::Place<'_>, &[String], &AskTool<'_>),
        listing: &Listing<'_>,
    ) -> Result<Facts, Unkeyable> {
        let python = !matches!(run.kind, RunKind::Suite(_));
        let mut facts = found_in(place, (required, own), ask, python)?;
        if reach.git || !reach.computed.is_empty() {
            let state = listing.git_state(reach.asks_branch() || !reach.computed.is_empty())?;
            facts.push((GIT.into(), fastgate_base::hex::encode(state)));
        }
        Ok(facts)
    }

    /// What each step of `apart` finds in its own launch context, with the version managers
    /// `asks` asks for it.
    fn found_by_steps(
        &self,
        (apart, asks): (&[Apart], &[mise::Asks<'_>]),
        (place, asked, images): (&python::Place<'_>, &Path, &[&str]),
        reach: &Reach,
    ) -> Result<Facts, Unkeyable> {
        let mut facts = Facts::new();
        for (step, asks) in apart.iter().zip(asks) {
            let own = reach.reached_by(|entry| entry == step.index);
            let around = (place, &*asks.which, asked, images);
            facts.extend(self.found_by_step(step, around, &own)?);
        }
        Ok(facts)
    }

    /// What the step `step`, which starts in a launch context other than its target's, finds in
    /// its own, from the words and engines `reach` that its command reached: the modules a variable
    /// adds, its Python, the settings of the programs it reaches, and the images of `images` in each
    /// container engine it starts. Each fact is named for the step.
    fn found_by_step(
        &self,
        step: &Apart,
        (place, which, asked, images): (&python::Place<'_>, &Which<'_>, &Path, &[&str]),
        reach: &Reach,
    ) -> Result<Facts, Unkeyable> {
        let root = &self.loaded.root;
        let place = python::Place {
            cwd: root,
            asked,
            search: &step.search,
            env: &step.env,
            which,
            ..*place
        };
        let ask = |query: &ToolQuery| {
            let query = moved(query, (root, asked));
            self.answers.ask(&query, &step.effective, &step.env)
        };
        let mut found = found_in(&place, (&step.programs, reach), &ask, true)?;
        if !reach.engines.is_empty() {
            let limit = containers::LIMIT;
            let ask = |query: &ToolQuery| {
                self.answers
                    .ask_within(query, &step.effective, &step.env, limit)
            };
            found.extend(containers::images(images, &reach.engines, asked, &ask)?);
        }
        let named = |(name, value)| (format!("step.{}: {name}", step.name), value);
        Ok(found.into_iter().map(named).collect())
    }

    /// How the programs of the target `run` start, asked from the folder `asked`, when fastgate
    /// starts the target as `outer`.
    pub(super) fn own(
        &self,
        (run, asked): (&fastgate_workspace::config::Run, &Path),
        (environment, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Own, Unkeyable> {
        if run.wrap.is_empty() {
            return Ok(Own::plain(environment, launched));
        }
        // The `wrap` can choose by a variable of the runner's too.
        let start = self.languages.tool_start(run);
        let (effective, env) = start.around((environment, launched));
        let outer = Launch { effective, env };
        let inside = self.inside((&run.wrap, asked), &outer)?;
        Ok(Own {
            launch: inside.launch(outer.clone()),
            fact: inside.digest(self.answers.keys(), &self.loaded.root),
            leads_back: inside.keeps_arguments(),
            outer,
        })
    }

    /// What the target's language adds to its inputs at `listing`, `None` for a command,
    /// which has none. A language that cannot name its toolchain proves no pass.
    fn derived(
        &self,
        target: &str,
        from: (&Path, &Path),
        own: &Own,
        listing: &Listing<'_>,
    ) -> Result<Option<PassInputs>, Unkeyable> {
        let run = &self.loaded.config.runs[target];
        if matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_)) {
            return Ok(None);
        }
        // The key asks the very tool that the runner starts: with the same variables, and as the
        // target's `wrap` leads to it.
        let start = self.languages.tool_start(run);
        let launch = match run.wrap.is_empty() {
            true => {
                let plain = (&own.launch.effective[..], &own.launch.env);
                let (effective, env) = start.around(plain);
                Cow::Owned(Launch { effective, env })
            }
            false => Cow::Borrowed(&own.launch),
        };
        let missing = (&start, run.timeout);
        let note = |query: &ToolQuery, answer: &Result<String, String>| {
            let steady = |name: &str| self.steady(name);
            let under = Under {
                wrap: &run.wrap,
                says: inside::Says::Itself,
                cwd: from.1,
                launch: &own.outer,
                steady: &steady,
            };
            match run.wrap.is_empty() {
                true => {
                    let launch = (&launch.effective[..], &launch.env);
                    (self.answers).note_unanswered(query, launch, missing, answer);
                }
                false => (self.answers).note_unanswered_under(query, &under, missing, answer),
            }
        };
        let env = match self.languages.finds_outside_wrap(run) {
            true => &own.outer.env,
            false => &launch.env,
        };
        let launch = (&launch.effective[..], &launch.env);
        let ask = |query: &ToolQuery| {
            let query = &*moved(query, from);
            let settled_by = self.languages.settled_by(run, query);
            let place = (listing, &settled_by[..]);
            let answer = self
                .answers
                .ask_settled_at(query, launch, place, |answer, settlers| {
                    let sub_ask = |sub: &ToolQuery| {
                        let sub = &*moved(sub, from);
                        let sub_by = self.languages.settled_by(run, sub);
                        self.answers.ask_settled_at(
                            sub,
                            launch,
                            (listing, &sub_by[..]),
                            |sub_ans, sub_set| {
                                self.languages
                                    .settled_answer(run, sub, sub_ans, sub_set, &|_| {
                                        Err("nested settled query not supported".into())
                                    })
                            },
                        )
                    };
                    self.languages
                        .settled_answer(run, query, answer, settlers, &sub_ask)
                });
            note(query, &answer);
            answer
        };
        self.languages
            .snapshot_inputs(&self.loaded.root, run, env, &ask, self.audit)
            .ok_or_else(|| Unkeyable::new("this runner does not name its toolchain yet".into()))?
            .map(Some)
            .map_err(Unkeyable::new)
    }
}

/// How a target starts.
pub(super) struct Own {
    /// How fastgate starts it: its `wrap`, when it has one.
    pub(super) outer: Launch,
    /// How its own programs start.
    pub(super) launch: Launch,
    /// What its key holds of the difference.
    fact: Option<String>,
    /// What [`Snapshot::leads_back`] says.
    leads_back: bool,
}

impl Own {
    /// A target without a `wrap`.
    fn plain(environment: &[(OsString, OsString)], launched: &BTreeMap<String, String>) -> Self {
        let launch = Launch {
            effective: environment.to_vec(),
            env: launched.clone(),
        };
        Self {
            outer: launch.clone(),
            launch,
            fact: None,
            leads_back: true,
        }
    }
}

/// What a command finds in the environment of `place`: it refuses a module folder outside the
/// checkout that a variable adds, and counts the Python it runs, when `python` says so, and the
/// settings of the programs the words reach.
fn found_in(
    place: &python::Place<'_>,
    (required, reach): (&[String], &Reach),
    ask: &AskTool<'_>,
    python: bool,
) -> Result<Facts, Unkeyable> {
    outside::modules(place)?;
    let mut facts = match python {
        true => python::facts(place, (required, reach), ask, until())?,
        false => Vec::new(),
    };
    facts.extend(outside::settings(place.env, reach));
    Ok(facts)
}

/// Adds what the reads table says the programs of a target read to its key: their globs join its
/// reads, and what they look for joins its facts. A path looked for that is a link, or has one on
/// the way, is an error, because what a program finds there can change while the kind stays.
fn counted(
    read: Reads<'_>,
    loaded: &Loaded,
    (beside, facts): (&mut Beside, &mut Vec<(String, String)>),
) -> Result<(), Unkeyable> {
    let Some(looked) = looked(&loaded.root, &read.looks) else {
        let why = "a path that the reads table looks for is a link, or cannot be read";
        return Err(Unkeyable::new(why.to_owned()));
    };
    let pattern = |(glob, source): &(String, Option<&Location>)| Pattern {
        glob: glob.clone(),
        source: source
            .cloned()
            .unwrap_or_else(|| Location::file(&loaded.root)),
    };
    beside.reads.extend(read.globs.iter().map(pattern));
    facts.push(("looks".into(), looked));
    Ok(())
}

/// What the reads table says the programs of `target` read, when it speaks of them.
fn table_reads<'t>(
    table: &'t Table,
    target: &str,
    run: &fastgate_workspace::config::Run,
) -> Option<Reads<'t>> {
    let language = match &run.kind {
        RunKind::Rust(_) => Language::Rust,
        RunKind::Go(_) => Language::Go,
        RunKind::Suite(suite) => {
            let language = super::suites::language(suite)?;
            return fastgate_reuse::whole::suite(table, language, target);
        }
        _ => return None,
    };
    fastgate_reuse::whole::reads(table, language)
}

/// One scope determines both pass content and the revisions checked during a run. `sources` are the
/// scripts behind the target's commands, or `None` where any file of the checkout may be one.
fn scope(
    inputs: RunInputs,
    request: &declared::Request<'_>,
    target: &str,
    listing: &Listing<'_>,
    outputs: &Outputs,
    sources: Option<&BTreeSet<PathBuf>>,
) -> Result<Arc<RunInputs>, Unkeyable> {
    let inputs = listing.project_inputs(inputs, request, target, outputs, sources)?;
    if sources.is_none()
        && !fastgate_reuse::observe::AVAILABLE
        && inputs
            .whole()
            .uncovered()
            .iter()
            .any(|p| !outputs.prune_ignored(&listing.files().root().join(p)))
    {
        return Err(Unkeyable::new("a program whose name is computed may read ignored files that this computer cannot see. Name them in `reads`, or write the program's name as it is".into()));
    }
    Ok(inputs)
}

/// `query` as the look asks it: a question in the target's `cwd`, or below it, is asked from the
/// folder chosen for the look, `from.1`, while a step has yet to make `cwd`. Every process a look
/// starts for a target, a language's version question included, goes through here.
fn moved<'q>(query: &'q ToolQuery, (cwd, asked): (&Path, &Path)) -> Cow<'q, ToolQuery> {
    if asked == cwd || !query.cwd.starts_with(cwd) {
        return Cow::Borrowed(query);
    }
    Cow::Owned(ToolQuery {
        cwd: asked.to_owned(),
        ..query.clone()
    })
}

/// The folder that the tools of a target starting in `cwd` are asked from. No step makes the
/// `cwd` of a target that needs none, so its pass holds only while the folder is there: the
/// target cannot start without it.
fn asked_from<'a>(cwd: &'a Path, root: &Path, prepared: bool) -> Result<&'a Path, Unkeyable> {
    if !prepared && matches!(cwd.try_exists(), Ok(false)) {
        let shown = cwd.strip_prefix(root).unwrap_or(cwd).display();
        return Err(Unkeyable::new(format!(
            "its `root`, `{shown}`, does not exist"
        )));
    }
    Ok(super::tools::asked_from(cwd, prepared))
}

/// The listing with every file of the checkout for a target that may read `all` of them, or with
/// those its whole reach holds. `None` when `listing` serves as it is.
fn widened<'a>(
    listing: &Listing<'a>,
    loaded: &Loaded,
    target: &str,
    (all, whole_reach): (bool, bool),
) -> Result<Option<Arc<Listing<'a>>>, Unkeyable> {
    if all {
        listing.checkout(until())
    } else if whole_reach {
        listing.reaching_all(&loaded.project, target, until())
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::asked_from;
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::fs;

    #[test]
    fn a_target_with_a_recipe_is_prepared_for_missing_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        };
        write(".fastgate/fastgate.yaml", "");
        write(".fastgate/recipes/gen.yaml", "run: ['true']\nreads: []\n");
        write(
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  \
             t: { type: test, root: dist/app, recipes: [gen], run: ['true'], reads: [] }\n  \
             plain: { type: test, root: dist/app, run: ['true'], reads: [] }\n",
        );
        write("app/code", "");
        let loaded = load(&LoadOptions::files_only(Find::Upward(
            dir.path().to_path_buf(),
        )))
        .expect("config loads");
        let missing = dir.path().join("dist/app");
        let prepared = loaded.config.has_prerequisites_with_above("app.t", &[]);
        assert!(prepared);
        assert_eq!(
            asked_from(&missing, dir.path(), prepared).unwrap(),
            dir.path()
        );
        let plain = loaded.config.has_prerequisites_with_above("app.plain", &[]);
        assert!(!plain);
        assert!(asked_from(&missing, dir.path(), plain).is_err());
    }
}
