//! The packages that a compiler builds, with everything that they use, as its own tool names them.

use super::Code;
use crate::language::PassInputs;
use crate::recipes::Blocks;
use crate::recipes::moment::Names;
use crate::verdict_cache::ask_tool;
use fastgate_workspace::config::{
    Block, BuildSettings, CodeLanguage, DEFAULT_TIMEOUT, Filled, GoTest, Run, RunKind, RustBuild,
    RustTargets, RustTest,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long one question to a compiler's tool may take.
const LIMIT: Duration = Duration::from_secs(30);

impl Blocks<'_> {
    /// The files of the block's packages and of all that they use.
    pub(super) fn built(
        &self,
        language: CodeLanguage,
        (block, filled): (&Block, &Filled),
        names: &Names,
    ) -> Result<Code, String> {
        let kind = match language {
            CodeLanguage::Go => RunKind::Go(GoTest {
                packages: block.packages.clone(),
                trimpath: None,
                parallel: true,
            }),
            _ => self.rust(block, filled)?,
        };
        let run = asked(kind, self.root.join(&block.root));
        let env = self.environment(filled);
        let ask = |query: &_| ask_tool(query, &env, LIMIT);
        let inputs = self.languages.of(&run).and_then(|language| {
            let found = language.pass_inputs(self.root, &run, &env, &ask)?;
            Some(found.map_err(|why| format!("the code of its packages is not known: {why}")))
        });
        let inputs = inputs.ok_or("no tool here names the code of its packages")??;
        self.below(block, inputs, names)
    }

    fn below(&self, block: &Block, inputs: PassInputs, names: &Names) -> Result<Code, String> {
        let root = fastgate_base::path::canonical(self.root).map_err(|why| why.to_string())?;
        let mut found = Code {
            from: inputs.files.into_iter().collect(),
            facts: inputs.facts.into_iter().map(Into::into).collect(),
            ..Code::default()
        };
        found.files.clone_from(&found.from);
        let makes = self.makes(block);
        // A package that names no file for some of what it reads may read all of them.
        let whole = inputs.whole_reach.then_some(root.clone());
        for folder in inputs.folders.iter().chain(&whole) {
            let below = folder.strip_prefix(&root).map_err(|_| {
                let folder = folder.display();
                format!("the package in `{folder}` is outside the project")
            })?;
            let inside = |name: &&String| Path::new(name).starts_with(below);
            for name in names.all.iter().filter(inside) {
                if !makes(name) {
                    found.take((self.root, names), name);
                }
            }
        }
        Ok(found)
    }

    /// The packages as a test would build them. The manifest is the one that Cargo takes: the one
    /// that a command names, or the nearest above the folder where the commands start.
    fn rust(&self, block: &Block, filled: &Filled) -> Result<RunKind, String> {
        let words = filled.run.iter().flatten();
        let mut named = words.skip_while(|word| *word != "--manifest-path").skip(1);
        let folder = PathBuf::from(&block.root);
        let mut above = folder.ancestors().map(|folder| folder.join("Cargo.toml"));
        let manifest = match named.next() {
            Some(named) => Some(folder.join(named)),
            None => above.find(|path| self.root.join(path).is_file()),
        };
        let manifest = manifest.ok_or("no `Cargo.toml` is in its `root` or above it")?;
        let build = RustBuild {
            manifest: manifest.to_string_lossy().into_owned(),
            manifest_declared: manifest,
            packages: block.packages.clone(),
            features: Vec::new(),
            target_dir: None,
            profile: None,
            // A block runs no documentation tests, so nothing scans for the files that they read.
            targets: RustTargets {
                lib: true,
                bins: true,
                ..RustTargets::default()
            },
            group: None,
            settings: BuildSettings::default(),
        };
        Ok(RunKind::Rust(RustTest {
            build,
            doc_only: false,
            case_wrap: Vec::new(),
            filter: None,
            case_prefixes: Vec::new(),
            names: Default::default(),
            flags: Vec::new(),
            run_ignored: Default::default(),
            parallel: true,
            data_readers: None,
        }))
    }
}

/// What the language is asked about. Nothing starts it.
fn asked(kind: RunKind, folder: PathBuf) -> Run {
    Run {
        kind,
        cwd: Some(folder),
        wrap: Vec::new(),
        env: BTreeMap::new(),
        budget: None,
        needs: Vec::new(),
        timeout: DEFAULT_TIMEOUT,
        settings: Default::default(),
        strict_profile_packages: BTreeMap::new(),
        explicit_profile_debug: false,
        rust_manifests: Vec::new(),
        skips: Vec::new(),
        database: None,
        resources: Vec::new(),
        resource_env: BTreeMap::new(),
        requests: Default::default(),
        connections_per_case: None,
    }
}
