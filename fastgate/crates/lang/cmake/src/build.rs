//! Configures and builds a project in its own folder, each only as far as something changed.

mod deps;
mod errors;
mod tools;

use crate::asked::{self, Asked, Own};
use crate::changes::{self, Configure, Moment, now, walk};
use crate::folder::{Build, FASTGATE, Folder, Record, SETTINGS, TRACE};
use crate::project::{Project, start};
use crate::sharing::{
    self, Sharing,
    paths::{LINK, Place},
};
#[cfg(target_os = "linux")]
pub(crate) use deps::commands::{Generated, generated};
#[cfg(unix)]
pub(crate) use deps::paths;
use errors::Printed;
use fastgate_base::path::canonical;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_run::contract::{Executed, Listing, RunCtx};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tools::{cache, compilers};

/// The oldest CMake whose CTest writes a JUnit report.
const OLDEST: (u32, u32) = (3, 21);

/// CMake's cache, by the names of its entries.
type Cache = BTreeMap<String, String>;

/// A finished build, and the lock that keeps its folder this run's own.
pub(crate) struct Built {
    pub dir: PathBuf,
    /// The configuration to build and test, when the folder holds several.
    pub config: Option<String>,
    /// The program `ctest`.
    pub ctest: String,
    /// CMake's version.
    pub version: String,
    /// Every file the compilers and configure step read for this build.
    pub compiled: CompiledInputs,
    /// Only the files that compilers actually read (excluding configure-only files).
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub compiler_read: BTreeSet<PathBuf>,
    /// The files among them that the build itself made, by their paths from `dir`.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub made: BTreeSet<String>,
    /// Where the build takes the checkout from, when it shares its compiles.
    pub place: Option<Place>,
    _folder: Folder,
}

/// Why there is nothing to test.
pub(crate) enum Stop {
    /// The project's own configure or build failed.
    Unbuilt(Box<Diagnostic>),
    Fault(Box<Diagnostic>),
    /// The project was not configured through the link of a shared build, for this reason. The same
    /// project may build in a folder that shares nothing.
    Apart(String),
}

impl From<Box<Diagnostic>> for Stop {
    fn from(fault: Box<Diagnostic>) -> Self {
        Self::Fault(fault)
    }
}

impl From<Stop> for Executed {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Unbuilt(why) => Self::new(Listing::Unbuilt(*why), None, Vec::new()),
            Stop::Fault(why) => Self::stopped(*why),
            // The runner builds such a project again, so none is left here.
            Stop::Apart(why) => Self::stopped(Diagnostic::error(&code::CANNOT_START, why)),
        }
    }
}

/// One target's build.
pub(crate) struct Builder<'a> {
    pub ctx: &'a RunCtx<'a>,
    pub project: &'a Project<'a>,
    /// What makes the compiles of the build shared.
    pub sharing: Option<&'a Sharing>,
    /// The environment its children get.
    pub env: &'a BTreeMap<String, String>,
    /// How many compilers run at once.
    pub width: String,
}

impl Builder<'_> {
    /// Builds the project in `folder`, which this run has to itself.
    pub(crate) fn build(&self, folder: Folder) -> Result<Built, Stop> {
        let dir = folder.build();
        let mut record = folder.record().unwrap_or_default();
        record.cmake = self.version(&record)?;
        let made_with = self.made_with(&record)?;
        if record.made_with != made_with {
            folder.empty().map_err(|why| self.fault(why))?;
            record = Record {
                cmake: record.cmake,
                ..Record::default()
            };
        }
        if let Some(why) = record.apart.take() {
            let seen = record.files.look(self.ctx.root);
            let seen = seen.map_err(|why| self.fault(why))?;
            // The project is asked again once a file that CMake may have read changed.
            if record.files.configure(&seen) == Configure::Keep {
                return Err(Stop::Apart(why));
            }
        }
        if let Some(sharing) = self.sharing {
            let _prepare = self.span("cmake_share_prepare");
            let ready = sharing.prepare(&folder, self.ctx.root);
            ready.map_err(|why| self.fault(why))?;
        }
        let configure = self.changes(&mut record, &dir)?;
        let mut built = self.make(&folder, &mut record, configure)?;
        // The build tool ran CMake itself, because a file it read changed. That leaves the old
        // list of tests where the project has none any more, and keeps the old cache.
        if folder.generated() != record.generated {
            built = self.make(&folder, &mut record, Configure::FreshCache)?;
        }
        let (entries, config, compiled) = built;
        Ok(Built {
            dir,
            config,
            ctest: self.program(&entries, "CMAKE_CTEST_COMMAND", "ctest"),
            version: record.cmake.1,
            compiled,
            compiler_read: record.files.compiler_read(),
            made: record.made.unwrap_or_default(),
            place: self.place(&folder),
            _folder: folder,
        })
    }

    fn place(&self, folder: &Folder) -> Option<Place> {
        self.sharing?;
        Place::new(folder.dir(), self.ctx.root)
    }

    /// Configures and builds once. Gives CMake's cache, the configuration when the folder holds
    /// several, and what the compilers read.
    fn make(
        &self,
        folder: &Folder,
        record: &mut Record,
        configure: Configure,
    ) -> Result<(Cache, Option<String>, CompiledInputs), Stop> {
        let whole = matches!(record.build, Build::Ended(_));
        self.configure(folder, record, configure)?;
        let entries = cache(&folder.build()).map_err(|why| self.fault(why))?;
        let several = entries
            .get("CMAKE_CONFIGURATION_TYPES")
            .is_some_and(|types| !types.is_empty());
        let config = several.then(|| self.project.build_type.unwrap_or("Debug").to_owned());
        let compiled = self.compile(folder, record, &entries, config.as_deref(), whole)?;
        Ok((entries, config, compiled))
    }

    /// Looks at the files, and says what the configure call has to do about what changed. A change
    /// the build tool cannot see makes the next build a clean one.
    fn changes(&self, record: &mut Record, dir: &Path) -> Result<Configure, Stop> {
        let seen = record.files.look(self.ctx.root);
        let seen = seen.map_err(|why| self.fault(why))?;
        let (cut_off, built) = match record.build {
            Build::Never => (false, (0, 0)),
            Build::Running(since) if dir.is_dir() => {
                let left = drop_unfinished(dir, since);
                (true, left.map_err(|why| self.fault(why))?)
            }
            Build::Running(since) => (true, since),
            Build::Ended(at) => (false, at),
        };
        let mut configure = if record.configured && !cut_off {
            record.files.configure(&seen)
        } else {
            Configure::FreshCache
        };
        // One that was cut off never recorded what it read, so then any file may matter.
        let rules = OnceCell::new();
        let named =
            |path: &str| cut_off || deps::named(rules.get_or_init(|| deps::rules(dir)), path);
        if let Some(path) = record.files.unseen(&seen, built, &named) {
            self.ctx.launcher.note(&format!(
                "builds everything again: {path} changed in a way that file times do not show"
            ));
            record.clean = true;
            // CMake may have read it too, as a template does.
            configure = configure.max(Configure::Again);
        }
        record.files = seen;
        let asked = match &record.asked {
            Some(asked) if configure != Configure::FreshCache => {
                asked.configure(self.ctx.root, self.project.promise.as_ref())
            }
            _ => Ok(Configure::Again),
        };
        Ok(configure.max(asked.map_err(|why| self.fault(why))?))
    }

    fn configure(
        &self,
        folder: &Folder,
        record: &mut Record,
        configure: Configure,
    ) -> Result<(), Stop> {
        record.build = Build::Running(now());
        record.configured = configure == Configure::Keep;
        folder.write(record).map_err(|why| self.fault(why))?;
        match configure {
            Configure::Keep => return Ok(()),
            Configure::Again => {}
            Configure::FreshCache => folder.forget_cache().map_err(|why| self.fault(why))?,
        }
        folder.forget_tests().map_err(|why| self.fault(why))?;
        let dir = folder.build();
        let mut argv = vec!["cmake".to_owned()];
        let root = match self.sharing {
            Some(_) => folder.checkout(),
            None => self.ctx.root.to_owned(),
        };
        let source = self.project.source(&root);
        for (flag, path) in [("-S", &source), ("-B", &dir)] {
            argv.extend([flag.to_owned(), path.display().to_string()]);
        }
        let preset = self.project.preset.map(|name| format!("--preset={name}"));
        argv.extend(preset);
        let cwd = start(self.ctx.run, self.ctx.root);
        let generator = self
            .project
            .generator(cwd, &|name| self.env.get(name).cloned());
        argv.extend(generator.map(|name| format!("-G{name}")));
        let kind = self.project.build_type;
        argv.extend(kind.map(|kind| format!("-DCMAKE_BUILD_TYPE={kind}")));
        argv.extend_from_slice(self.project.words);
        let trace = folder.trace();
        argv.extend(asked::trace_to(&trace));
        let walk = self.span("cmake_configure_walk");
        let before = asked::tree(self.ctx.root, self.project.promise.as_ref());
        let before = before.map_err(|why| self.fault(why))?;
        drop(walk);
        let place = self.place(folder);
        let launchers = match self.sharing {
            Some(_) => Sharing::launchers(folder),
            None => Vec::new(),
        };
        let started = now();
        let configuring = self.span("cmake_configure");
        let configured = self.work(
            &argv,
            &launchers,
            place.as_ref(),
            "CMake could not configure the project",
        );
        drop(configuring);
        let entries = cache(&dir).map_err(|why| self.fault(why));
        let own = |entries: &Cache| entries.get("CMAKE_ROOT").map(PathBuf::from);
        let cmake = entries.as_ref().ok().and_then(own);
        let own = Own {
            root: self.ctx.root,
            build: &dir,
            cmake: cmake.as_deref(),
        };
        // A shared build reads the checkout through its link, so the trace names the link; read
        // as the checkout's own paths, or nothing is known and the next run configures again.
        let read = match &place {
            Some(place) => real_trace(&trace, place),
            None => Ok(()),
        };
        let reading = self.span("cmake_trace_read");
        record.asked = read
            .and_then(|()| Asked::read(&trace, &own, started, before))
            .ok();
        drop(reading);
        let _ = std::fs::remove_file(&trace);
        if let (Err(Stop::Unbuilt(why)), Some(_)) = (&configured, self.sharing) {
            return Err(Stop::Apart(why.cause.clone()));
        }
        configured?;
        let entries = entries?;
        record.compilers = compilers(&entries);
        record.made_with = self.made_with(record)?;
        record.configured = true;
        record.generated = folder.generated();
        folder.write(record).map_err(|why| self.fault(why))?;
        match self.sharing {
            Some(_) => self.stays_inside(folder, record),
            None => Ok(()),
        }
    }

    /// Stops a shared build that names a file outside the checkout through the link, and records
    /// that for the next run.
    fn stays_inside(&self, folder: &Folder, record: &mut Record) -> Result<(), Stop> {
        let own = [LINK, "build", FASTGATE, SETTINGS, TRACE];
        let Some(name) = deps::escaped(&deps::words(&folder.build()), folder.dir(), &own) else {
            return Ok(());
        };
        let why = format!("it uses `{name}`, which lies beside the checkout");
        record.apart = Some(why.clone());
        folder.write(record).map_err(|why| self.fault(why))?;
        Err(Stop::Apart(why))
    }

    /// Runs the build tool, and records what it read. A build that failed is recorded too, because
    /// the objects it made stay. One that was stopped counts as cut off. `whole` says that the
    /// folder's last build recorded what it read; without that, what every object read counts.
    fn compile(
        &self,
        folder: &Folder,
        record: &mut Record,
        entries: &Cache,
        config: Option<&str>,
        whole: bool,
    ) -> Result<CompiledInputs, Stop> {
        let dir = folder.build();
        let mut argv = vec![
            self.program(entries, "CMAKE_COMMAND", "cmake"),
            "--build".to_owned(),
            dir.display().to_string(),
            format!("-j{}", self.width),
        ];
        argv.extend(config.map(|config| format!("--config={config}")));
        if let Some(sharing) = self.sharing {
            self.share(sharing, folder, record);
        }
        let place = self.place(folder);
        if std::mem::take(&mut record.clean) {
            let clean = [&argv[..], &["--target=clean".to_owned()]].concat();
            self.work(&clean, &[], None, "the build folder could not be cleaned")?;
        }
        let started = now();
        let building = self.span("cmake_build_tool");
        let built = self.work(&argv, &[], place.as_ref(), "the build failed");
        drop(building);
        if let Some(line) = self
            .sharing
            .and_then(|_| sharing::counted(&folder.compiles()))
        {
            self.ctx.launcher.note(&line);
        }
        if let Err(Stop::Fault(why)) = built {
            return Err(Stop::Fault(why));
        }
        let _deps = self.span("cmake_deps_read");
        let since = record.made.as_ref().map_or((0, 0), |_| started);
        let read = deps::read(entries, &dir, since, whole, &|argv, line| {
            self.lines(argv, line).map_err(|why| why.cause)
        });
        let (read, made) = read.map_err(|why| self.fault(why))?;
        record.made.get_or_insert_default().extend(made);
        let configured = self.configured(folder, record, entries);
        record.files.read(&configured, started, false);
        record.files.read(&read, started, true);
        let mut compiled = record.files.compiled(&read, &configured);
        if let Some(asked) = &record.asked {
            asked.add_probes(&mut compiled);
        }
        compiled.output_dirs.insert(dir);
        record.build = Build::Ended(now());
        folder.write(record).map_err(|why| self.fault(why))?;
        built.map(|()| compiled)
    }

    /// The files that CMake read to configure the build. Those in the checkout count too, because the
    /// boundary may leave one out, such as the top `CMakeLists.txt`. The key holds CMake itself, so
    /// not each of the files that came with it.
    fn configured(&self, folder: &Folder, record: &Record, entries: &Cache) -> BTreeSet<String> {
        let (dir, link) = (folder.build(), folder.checkout());
        let own = entries.get("CMAKE_ROOT").map(Path::new);
        let known: Vec<&Path> = [Some(&*dir), own].into_iter().flatten().collect();
        let real = |path: String| match Path::new(&path).strip_prefix(&link) {
            Ok(below) => self.ctx.root.join(below).display().to_string(),
            Err(_) => path,
        };
        let linked = self.linked_compilers(record);
        let asked = record.asked.iter().flat_map(|asked| asked.files_read());
        let asked = asked.filter(|path| !linked.contains(&Path::new(path)));
        let named = deps::configured(&dir, &known).into_iter();
        named.map(real).chain(asked.cloned()).collect()
    }

    /// The compilers that a link in the checkout leads to outside it. The key finds each by the search
    /// path, and a pass can hold no file behind such a link.
    fn linked_compilers<'r>(&self, record: &'r Record) -> Vec<&'r Path> {
        let place = |path: &Path| canonical(path).unwrap_or_else(|_| path.to_owned());
        let root = place(self.ctx.root);
        let compilers = record.compilers.iter().map(PathBuf::as_path);
        let named = compilers.filter(|path| path.starts_with(self.ctx.root));
        named
            .filter(|path| !place(path).starts_with(&root))
            .collect()
    }

    /// Readies the store and tells the build's compiler calls how to use it. Without those
    /// settings each compile runs alone, so the build's result stays the same.
    fn share(&self, sharing: &Sharing, folder: &Folder, record: &Record) {
        if let Err(why) = self.ready(sharing, folder, record) {
            let _ = std::fs::remove_file(folder.settings());
            let line = format!("compiles without the store of shared files: {why}");
            self.ctx.launcher.note(&line);
        }
    }

    fn ready(&self, sharing: &Sharing, folder: &Folder, record: &Record) -> Result<(), String> {
        let store = sharing.store()?;
        let cause = |stop: Stop| match stop {
            Stop::Unbuilt(why) | Stop::Fault(why) => why.cause,
            Stop::Apart(why) => why,
        };
        let compilers = self.identities(record, store).map_err(cause)?;
        sharing.start(folder, self.ctx.root, &compilers)
    }

    /// Runs one step of the build. A step that ended by itself with an error failed on the project,
    /// and `what` with the first error it printed says how.
    fn work(
        &self,
        argv: &[String],
        env: &[(String, String)],
        place: Option<&Place>,
        what: &str,
    ) -> Result<(), Stop> {
        let printed = RefCell::new(Printed::default());
        let ended = self.ctx.launcher.run_observed(
            argv,
            env,
            self.ctx.target_cap(),
            &mut |line| {
                printed.borrow_mut().line(line);
                true
            },
            &mut |line| printed.borrow_mut().line(line),
        )?;
        self.ctx.launcher.freeze()?;
        match ended.exit {
            Some(0) => Ok(()),
            Some(_) => {
                let failure = self.diagnostic(&code::TARGET_FAILED, what.to_owned());
                let redact = |text: &str| {
                    let text = self.ctx.launcher.redact(text);
                    place.map_or(text.clone(), |place| place.real(&text))
                };
                Err(Stop::Unbuilt(
                    printed.take().explain(&redact, failure).boxed(),
                ))
            }
            None => {
                let how = if ended.killed {
                    "it was stopped at the target's time cap"
                } else {
                    "a signal ended it"
                };
                let why = format!("{what}: {how}");
                Err(Stop::Fault(
                    self.diagnostic(&code::INTERRUPTED, why).boxed(),
                ))
            }
        }
    }

    /// A timed part of the build, for the run's stage timings.
    fn span(&self, name: &'static str) -> fastgate_base::trace::SpanGuard {
        fastgate_base::trace::target_span(name, self.ctx.target)
    }

    fn fault(&self, why: String) -> Stop {
        Stop::Fault(self.ctx.cannot_start(&why).boxed())
    }

    fn diagnostic(&self, code: &'static fastgate_diag::Code, why: String) -> Diagnostic {
        Diagnostic::error(code, format!("target `{}`: {why}", self.ctx.target))
    }
}

/// Leaves in `dir` no file that a build cut off since `since` may have written in part, and gives
/// the moment the files that stay were made by. Ninja keeps a log of what it finished. Make knows
/// nothing but the files, so every one since then goes, but the lists of what the older objects
/// were made from, which CMake writes whole.
fn drop_unfinished(dir: &Path, since: Moment) -> Result<Moment, String> {
    let ninja = dir.join(".ninja_log").is_file();
    let (mut newest, mut unfinished) = (since, Vec::new());
    walk(dir, &mut |path, meta| {
        let written = meta.modified().map_or(since, changes::moment);
        let list = path
            .file_stem()
            .is_some_and(|name| name == "compiler_depend");
        if ninja {
            newest = newest.max(written);
        } else if changes::since(written, since) && !list {
            unfinished.push(path);
        }
    })?;
    for path in unfinished {
        std::fs::remove_file(&path).map_err(|why| format!("{}: {why}", path.display()))?;
    }
    Ok(newest)
}

/// Rewrites the trace at `trace`, which names the checkout through the link of a shared build, with
/// the checkout's own paths, so what CMake read is known by the paths the next run looks at.
fn real_trace(trace: &Path, place: &Place) -> Result<(), String> {
    let text =
        std::fs::read_to_string(trace).map_err(|why| format!("{}: {why}", trace.display()))?;
    std::fs::write(trace, place.real(&text)).map_err(|why| format!("{}: {why}", trace.display()))
}
