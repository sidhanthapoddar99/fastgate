//! The inputs of a target at one moment, as its key holds them.

mod to_worker;
pub(super) use to_worker::SnapshotHandoff;

use super::around::{self, Beside};
use super::before_wrap::Before;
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
    declared::{self, Around, Derived, Elsewhere, Listing, RunInputs, Sees},
    files::Files,
    outputs::Outputs,
};
use fastgate_workspace::config::{Loaded, Run as TargetRun, RunKind};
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
const SELECTION: &str = "Git refs, HEAD and index";
type AskTool<'a> = dyn Fn(&ToolQuery) -> Result<String, String> + 'a;

/// How long one look at the inputs may take. The first one of a large checkout reads every file.
const LIMIT: Duration = Duration::from_secs(10);

pub(super) fn until() -> Instant {
    Instant::now() + LIMIT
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
    /// The build folders in the checkout that the target's tools will make.
    pub(super) unbuilt: Vec<super::build_folders::Unbuilt>,
    /// Whether fastgate's own program starts under the target's `wrap`, on the files of this run and
    /// with the arguments it is given.
    pub(super) leads_back: bool,
    /// Which build gives the target its tests in this run, where that is known to matter.
    pub(super) tests_from: Option<TestsFrom>,
    /// The look at the checkout that the inputs come from.
    pub(super) files: Arc<Files>,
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
            unbuilt: Vec::new(),
            leads_back: false,
            tests_from: None,
            files,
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

    pub(super) fn inputs_arc(&self) -> Arc<RunInputs> {
        Arc::clone(&self.inputs)
    }

    /// The ignored files that the target's pass rests on.
    pub(super) fn ignored(&self) -> &fastgate_cache::files::ignored::Ignored {
        self.inputs.whole().ignored()
    }

    pub(super) fn facts(&self) -> &[(String, String)] {
        &self.facts
    }

    /// The non-file facts excluding checkout Git state, which moves on every commit.
    pub(super) fn beside_files(&self) -> Facts {
        self.facts
            .iter()
            .filter(|(name, _)| name != GIT)
            .cloned()
            .collect()
    }

    /// Verifies that everything per-program passes rest on held unchanged between `self` and
    /// `after`: non-built files held by `reads`, any new or deleted counted file, and non-file
    /// facts (toolchain, wrap/mise/container/resource/recipe, installed packages). Edits to files
    /// read only by the build are allowed because programs were linked before tests ran.
    pub(super) fn verify_programs_unchanged(
        &self,
        after: &Self,
        reads: Option<&fastgate_reuse::program::DataReads>,
    ) -> Result<(), String> {
        let (Some(before_files), Some(after_files)) = (
            self.inputs().counted_files(),
            after.inputs().counted_files(),
        ) else {
            return Err("counted files could not be read after the run".to_owned());
        };
        let moved = self.inputs().moved_counted(after.inputs());
        if let Some(reads) = reads {
            if let Some(path) = reads.first_change(&before_files, &after_files, &moved) {
                return Err(format!("`{path}` changed while the tests ran"));
            }
        } else if before_files != after_files || !moved.is_empty() {
            return Err("counted files changed while the tests ran".to_owned());
        }
        if self.toolchain_digest() != after.toolchain_digest() {
            return Err("the toolchain changed during the command".to_owned());
        }
        if self.beside_files() != after.beside_files() {
            return Err("the environment or wrap changed during the command".to_owned());
        }
        if self.inputs().whole().ignored().installed()
            != after.inputs().whole().ignored().installed()
        {
            return Err("installed packages changed during the command".to_owned());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn include(&mut self, stamp: fastgate_cache::input::InputStamp) {
        self.digest.take();
        Arc::get_mut(&mut self.inputs)
            .expect("private test inputs")
            .include([stamp]);
    }

    /// Only a fresh execution may produce new ignored outputs.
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
            .filter(|(name, _)| {
                name == SELECTION || name.starts_with("resource ") || name.starts_with("recipe ")
            })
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

    /// Confirms a reused hit against a second look: all inputs, facts, and whether the build
    /// folder holds a group build must match.
    pub(super) fn verify_confirmed(
        &self,
        after: &Self,
        redactor: &crate::process::redact::Redactor,
        advice: &dyn Fn(&std::path::Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        self.verify_unchanged(after, None, redactor, advice)?;
        if self.tests_from != after.tests_from {
            return Err(Unkeyable::new(
                "the build folder changed while this run looked for an earlier result".into(),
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

/// The first two parts of a [`Snapshot::key`], without the folders' stamps, which move with any new
/// name beside a read, such as a build folder that a tool makes.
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
    checked: &'a BTreeMap<String, Check>,
    scoped: &'a BTreeMap<String, fastgate_workspace::config::Run>,
    contracts: &'a super::boundary::Contracts,
    repo: &'a fastgate_workspace::git::Repo,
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
            checked: &self.checked,
            scoped: &self.scoped,
            contracts: &self.contracts,
            repo: &self.place.repo,
        }
    }
}

impl Reader<'_> {
    /// The target's inputs at the moment of `listing`, which every snapshot of that moment shares
    /// across threads.
    pub(super) fn snapshot(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        listing: &Listing<'_>,
    ) -> Result<Snapshot, Unkeyable> {
        self.answers.look_at(listing.files());
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let prepared = loaded.config.has_prerequisites_with_above(target, &[]);
        let asked = asked_from(cwd, &loaded.root, prepared)?;
        let from = (cwd, asked);
        let check = self.checked.get(target);
        let draft = (self.contracts).draft(loaded, self.repo, (target, check.is_some()));
        let definition = loaded.project.target.get(target);
        let mut beside = Beside::of(&run.kind);
        if self.selecting && check.is_none() && !run.wrap.is_empty() {
            return Err(Unkeyable::new(
                "its key asks what a `wrap` sets, which only a run starts".into(),
            ));
        }
        let own = match check {
            Some(_) => Own::plain(environment, launched),
            None => self.own((run, cwd), (environment, launched))?,
        };
        // From here on, the environment is the one that the target's own programs get.
        let (environment, launched) = (&own.launch.effective[..], &own.launch.env);
        if check.is_some() {
            // A check tool starts nothing but itself, unlike a command.
            beside.programs = &[];
        }
        let mut started = beside.required.clone();
        let first = run.wrap.first().filter(|_| check.is_none());
        let before: Vec<Before<'_>> = first
            .map(|first| Before::new(first.clone(), cwd, own.outer.clone()))
            .into_iter()
            .collect();
        started.extend(first.cloned());
        let (behind, hidden) = self.behind_services(&run.resources, listing)?;
        let service_launch = (!behind.programs.is_empty()).then(service_launch);
        let service_place = service_launch
            .as_ref()
            .map(|(env, effective, _)| (&*loaded.root, (&effective[..], env)));
        let places = mise::Places::new((cwd, (environment, launched)), &before, service_place);
        let before_ask = mise::all_ask(&places.before, self.answers);
        let service_ask = places.services.as_ref().map(|p| p.asks(self.answers));
        let mut elsewhere: Vec<Elsewhere<'_>> = (before.iter().zip(&before_ask))
            .map(|(it, asks)| Elsewhere {
                tools: &it.program,
                programs: &[],
                cwd: it.cwd,
                search: &it.search,
                which: &*asks.which,
                unasked: &*asks.unasked,
            })
            .collect();
        let service_programs: Vec<&str> = behind.programs.iter().map(String::as_str).collect();
        let service_tools = match (&service_launch, &service_ask) {
            (Some((_, _, search)), Some(ask)) => found_service_tools(
                (&loaded.root, search, listing.paths()),
                &behind,
                &*ask.which,
            )?,
            _ => Vec::new(),
        };
        if let (Some((_, _, search)), Some(ask)) = (&service_launch, &service_ask) {
            elsewhere.push(Elsewhere {
                tools: &service_tools,
                programs: &service_programs,
                cwd: &loaded.root,
                search,
                which: &*ask.which,
                unasked: &*ask.unasked,
            });
        }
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
        // The key of a target that may read any listed file in its reach needs the bytes of each.
        // The look after the run starts from this moment's own look, which the extended look of
        // the moment after extends from, so Git is asked once for every target of the moment.
        let moment = Arc::clone(listing.files());
        if let Some(name) = definition.and_then(|def| def.value.container_override.as_ref()) {
            return Err(Unkeyable::new(format!(
                "the check sets `{name}`, which overrides `container-images: []`, so it always runs"
            )));
        }
        let fake = definition.is_some_and(|target| target.value.fake_containers);
        let images = definition.map_or(&[][..], |target| &target.value.container_images);
        let images: Vec<&str> = images.iter().map(|image| image.value.as_str()).collect();
        facts.extend(looks_fact(&loaded.root, definition)?);
        self.resources.append(
            &run.resources,
            (loaded, listing.files()),
            &mut files,
            &mut facts,
            &mut beside,
        )?;
        files.extend(settings.0);
        facts.extend(settings.1.into_iter().map(Into::into));
        if let Some(branch) = behind.git() {
            let state = fastgate_base::hex::encode(listing.git_state(branch)?);
            facts.push(("git behind its services".to_owned(), state));
        }
        let mut named =
            Named::of(listing.files().root(), loaded, (target, run)).files(&**listing.files());
        named.extend(behind.scripts.iter().cloned());
        let made = (loaded, self.recipes);
        super::recipes::append(target, made, &mut facts, &mut beside)?;
        let inspect = super::behind::inspected(run);
        let everything = check.is_none() && super::always_runs(loaded, target);
        let allowed = Allowed {
            containers: !images.is_empty() || fake,
            everything,
        };
        let reach = if inspect && check.is_none() {
            self.commands(target, allowed, launched, listing)?
        } else {
            Reach::default()
        };
        if let Some(why) = super::behind::forgotten(loaded, target, &reach.words) {
            return Err(Unkeyable::new(why));
        }
        facts.extend(ignore_rules(loaded));
        facts.extend(
            reach
                .declarations
                .iter()
                .map(|(source, name)| (format!("cache.data-names:{source}"), name.clone())),
        );
        reach.count_data(listing.files().root(), &mut files, &mut facts)?;
        let computed = !reach.computed.is_empty() || !behind.computed.is_empty();
        let roots = (listing.files().root(), &*loaded.root);
        beside.count_scripts(roots, &reach.unlisted)?;
        let checkout = computed || everything || reach.git_selection;
        let all = checkout || reach.needs_checkout;
        let wide = widened(listing, loaded, target, (all, whole_reach))?;
        let listing = wide.as_deref().unwrap_or(listing);
        facts.extend(super::always::facts(everything, listing)?);
        let asks = places.own.asks(self.answers);
        let mut programs: Vec<&str> = beside.programs.to_vec();
        if check.is_none() {
            programs.extend(
                reach
                    .programs
                    .iter()
                    .map(String::as_str)
                    .filter(|name| !name.is_empty() && !name.contains(['$', '\0']))
                    .filter(|name| {
                        !fake || name.contains('/') || containers::engine(name).is_none()
                    }),
            );
        }
        let request = declared::Request {
            root: &loaded.root,
            cwd,
            compiled: &loaded.compiled,
            targets: [target].into(),
            tools: &beside.required,
            configs: &[],
            search: &declared::search(environment),
            project: &loaded.project,
            around: Around {
                programs: &programs,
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
                _ if checkout => Sees::Everything,
                Ignored::Everything => Sees::Everything,
                Ignored::OwnPackages => Sees::Folders,
            },
        };
        if fake {
            facts.push(containers::clients(cwd, request.search, listing.paths())?);
        }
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
                search: request.search,
                env: launched,
                which: &*asks.which,
                paths: listing.paths(),
            };
            let ask = |query: &ToolQuery| self.answers.ask(query, environment, launched);
            facts.extend(
                python
                    .map(|home| place.packages(&home, until()))
                    .transpose()?,
            );
            if check.is_none() {
                let reached = (&place, &started[..], &ask as &AskTool<'_>);
                facts.extend(self.reached(run, &reach, reached, listing)?);
            }
        }
        let by_mise = self.by_mise((&mut inputs, listing.paths()), &places)?;
        facts.extend(by_mise.facts);
        let launch = (environment, launched);
        let engines: BTreeSet<&'static str> = reach
            .engines
            .iter()
            .chain(&behind.engines)
            .copied()
            .collect();
        facts.extend(self.image_facts(run, (&images, cwd), &engines, launch)?);
        let outputs = listing.outputs(&request)?;
        let inputs = if check.is_none() {
            let sources = (!computed && !reach.git_selection).then_some(&reach.sources);
            scope(inputs, &request, target, listing, &outputs, sources)?
        } else {
            fastgate_base::trace::record_input_snapshot();
            Arc::new(inputs)
        };
        let mut snapshot = Snapshot::new(warning, moment, inputs, facts, outputs);
        snapshot.looked = listing.began();
        snapshot.data_note = reach.pass_note();
        snapshot.draft = draft;
        snapshot.computed = reach.computed.iter().map(super::behind::hidden).collect();
        snapshot.computed.extend(hidden);
        snapshot.wrapped = by_mise.wrapped;
        snapshot.leads_back = leads_back;
        snapshot.tests_from = tests_from;
        snapshot.unbuilt = super::build_folders::absent(
            &build_outputs,
            build_mark.as_ref(),
            listing.files().root(),
        );
        Ok(snapshot)
    }

    /// The images that the target declares, as each engine that its commands name has them, or the
    /// plain engine when they name none, because its tests can start their containers themselves.
    fn image_facts(
        &self,
        run: &TargetRun,
        (images, cwd): (&[&str], &Path),
        engines: &BTreeSet<&'static str>,
        (environment, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Facts, Unkeyable> {
        if images.is_empty() && run.resources.is_empty() {
            return Ok(Vec::new());
        }
        let engines = containers::or_plain(engines);
        let mut facts = containers::images(images, &engines, cwd, &|query| {
            let limit = containers::LIMIT;
            self.answers.ask_within(query, environment, launched, limit)
        })?;
        let flags = crate::session::go_flags::image_inputs(
            self.languages,
            &self.loaded.root,
            run,
            launched,
        );
        facts.extend(flags.map_err(Unkeyable::new)?);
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
        allowed: Allowed,
        env: &BTreeMap<String, String>,
        listing: &Listing<'_>,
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
        let command = [(cwd, own, env)];
        let found = reach(self.sources, &**listing.files(), allowed, command.clone())?;
        if found.needs_checkout
            && let Some(all) = listing.checkout(until())?
        {
            let mut complete = reach(self.sources, &**all.files(), allowed, command)?;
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
        run: &TargetRun,
        reach: &Reach,
        (place, required, ask): (&python::Place<'_>, &[String], &AskTool<'_>),
        listing: &Listing<'_>,
    ) -> Result<Facts, Unkeyable> {
        let python = !matches!(run.kind, RunKind::Suite(_));
        let mut facts = found_in(place, (required, reach), ask, python)?;
        if reach.git_selection {
            let state = listing.git_selection()?;
            facts.push((SELECTION.into(), fastgate_base::hex::encode(state)));
            facts.push((
                "Git comparison files".into(),
                fastgate_base::hex::encode(listing.files().whole()),
            ));
        } else if reach.git || !reach.computed.is_empty() {
            let state = listing.git_state(reach.asks_branch() || !reach.computed.is_empty())?;
            facts.push((GIT.into(), fastgate_base::hex::encode(state)));
        }
        Ok(facts)
    }

    /// How the programs of the target `run` start, asked from the folder `cwd`, when fastgate
    /// starts the target as `outer`.
    pub(super) fn own(
        &self,
        (run, cwd): (&TargetRun, &Path),
        (environment, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> Result<Own, Unkeyable> {
        if run.wrap.is_empty() {
            return Ok(Own::plain(environment, launched));
        }
        // The `wrap` can choose by a variable of the runner's too.
        let start = self.languages.tool_start(run);
        let (effective, env) = start.around((environment, launched));
        let outer = Launch { effective, env };
        let inside = self.inside((&run.wrap, cwd), &outer, &run.pass_env)?;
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
        let run = self.run_for_inputs(target);
        let run = run.as_ref();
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
            let steady = |name: &str| self.steady(&run.pass_env, name);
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
            .snapshot_inputs(&self.loaded.root, run, env, &ask, self.audit, &|folder| {
                listing.files().under(folder)
            })
            .ok_or_else(|| Unkeyable::new("this runner does not name its toolchain yet".into()))?
            .map(Some)
            .map_err(Unkeyable::new)
    }

    /// The whole target's run config, carrying a narrowed Rust target's whole-build group when
    /// the whole target has no shared group of its own so `pass_inputs` checks the build folder.
    fn run_for_inputs(&self, target: &str) -> Cow<'_, fastgate_workspace::config::Run> {
        let whole = &self.loaded.config.runs[target];
        let (RunKind::Rust(whole_rust), Some(RunKind::Rust(part_rust))) =
            (&whole.kind, self.scoped.get(target).map(|part| &part.kind))
        else {
            return Cow::Borrowed(whole);
        };
        if whole_rust.build.group.is_some() || part_rust.build.group.is_none() {
            return Cow::Borrowed(whole);
        }
        let mut with_group = whole.clone();
        if let RunKind::Rust(rust) = &mut with_group.kind {
            rust.build.group = part_rust.build.group.clone();
        }
        Cow::Owned(with_group)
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

/// Moves a tool query that would start in `from.0` (the target's own `cwd`) to the nearest existing
/// folder chosen for the look, `from.1`, while a recipe has yet to make `cwd`. Every process a look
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

/// The folder that the tools of a target starting in `cwd` are asked from. No recipe makes the
/// `cwd` of a target that needs none, so its pass holds only while the folder is there: the
/// target cannot start without it.
fn asked_from<'a>(cwd: &'a Path, root: &Path, prepared: bool) -> Result<&'a Path, Unkeyable> {
    let absent = |dir: &Path| matches!(dir.try_exists(), Ok(false));
    if !prepared && absent(cwd) {
        let shown = cwd.strip_prefix(root).unwrap_or(cwd).display();
        return Err(Unkeyable::new(format!(
            "its `root`, `{shown}`, does not exist"
        )));
    }
    if !prepared || !absent(cwd) {
        return Ok(cwd);
    }
    Ok(cwd
        .ancestors()
        .skip(1)
        .find(|dir| !absent(dir))
        .unwrap_or(cwd))
}

/// Existence and kind of each path in `looks` and `configure-looks`, matching CMake's promise.
fn looks_fact(
    root: &Path,
    definition: Option<
        &fastgate_workspace::config::de::Sourced<
            fastgate_workspace::config::keys::target::TargetDef,
        >,
    >,
) -> Result<Option<(String, String)>, Unkeyable> {
    let Some(def) = definition.map(|at| &at.value) else {
        return Ok(None);
    };
    let mut paths = Vec::new();
    for entry in def.looks.iter().chain(&def.configure_looks) {
        if !paths.contains(&entry.value.as_str()) {
            paths.push(entry.value.as_str());
        }
    }
    if paths.is_empty() {
        return Ok(None);
    }
    let lines = fastgate_reuse::reads::looked(root, &paths).ok_or_else(|| {
        Unkeyable::new("a path in `looks` cannot be inspected or crosses a symbolic link".into())
    })?;
    Ok(Some(("looks".to_owned(), lines)))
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

/// The environment and search path that service commands start with.
fn service_launch() -> (
    BTreeMap<String, String>,
    Vec<(OsString, OsString)>,
    OsString,
) {
    let env = crate::resource_command::environment();
    let effective: Vec<(OsString, OsString)> =
        env.iter().map(|(k, v)| (k.into(), v.into())).collect();
    let search = declared::search(&effective);
    (env, effective, search)
}

/// The programs from `behind` that resolve on the service search path, so their interpreter chains
/// are hashed alongside the service's own scripts.
fn found_service_tools(
    place: (&Path, &std::ffi::OsStr, &fastgate_base::path::AskedPaths),
    behind: &Behind,
    which: &declared::Which<'_>,
) -> Result<Vec<String>, Unkeyable> {
    let mut found = Vec::new();
    for name in &behind.programs {
        if declared::program_in(place, name, which)?.is_some() {
            found.push(name.clone());
        }
    }
    Ok(found)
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
        let options = LoadOptions::files_only(Find::Upward(dir.path().to_path_buf()));
        let loaded = load(&options).expect("config loads");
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
