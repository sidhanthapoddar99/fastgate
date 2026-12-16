//! The packages that `go list -deps -test` prints for the test programs of a target, read the one
//! way that a pass's key and `fastgate check` both need: which of them are the person's own, where
//! each lies and what it is built from, and which build C, SWIG or assembly code beside Go.

mod assembly;

use crate::wide::Module;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The fields that `go list` prints: with every list of the files that a package is built from.
pub(crate) const FIELDS: &str = "-json=ImportPath,Name,Dir,Standard,Module,GoFiles,CgoFiles,CFiles,\
CXXFiles,MFiles,HFiles,FFiles,SFiles,SwigFiles,SwigCXXFiles,SysoFiles,EmbedFiles";

/// The lists whose files a C compiler or Go's assembler reads, with what the package builds. Go
/// names only the files of the package's own folder, and its build cache does not see a header
/// that such code includes from anywhere else.
const NATIVE: [(&str, &str); 4] = [
    ("CgoFiles", "builds C code with cgo"),
    ("SwigFiles", "builds C code with SWIG"),
    ("SwigCXXFiles", "builds C++ code with SWIG"),
    ("SFiles", "builds assembly"),
];

/// A package as `go list` prints it, with every list of the files that it is built from.
#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Package {
    import_path: String,
    name: String,
    dir: PathBuf,
    standard: bool,
    module: Option<Module>,
    #[serde(flatten)]
    files: BTreeMap<String, serde_json::Value>,
}

/// One package of the person's own code that the test programs are built from.
pub(crate) struct Own {
    /// Its import path. A package built again with its tests has the same one.
    pub(crate) path: String,
    pub(crate) dir: PathBuf,
    /// The folder of its module, or its own where it is in no module.
    pub(crate) module: PathBuf,
    pub(crate) go_mod: Option<PathBuf>,
    /// Each file it is built from.
    pub(crate) files: Vec<PathBuf>,
    /// The code beside Go that it builds, when it builds any.
    pub(crate) native: Option<&'static str>,
}

/// Every package that the test programs are built from.
#[derive(Default)]
pub(crate) struct Listed {
    pub(crate) own: Vec<Own>,
    /// The release of each module that is not the person's own. A released module is known by its
    /// version and its sum.
    pub(crate) releases: BTreeSet<String>,
    /// A package that is neither the person's own nor Go's and builds C, SWIG or assembly code,
    /// with what it builds.
    pub(crate) foreign: Option<String>,
    pub(crate) assembly: Vec<assembly::Sources>,
    /// A package of Go's own that builds C code, with the C flags that the person may set.
    pub(crate) standard_cgo: Option<String>,
}

/// The packages in what `go list` printed.
pub(crate) fn read(printed: &str) -> Result<Listed, String> {
    let mut packages = Vec::new();
    for package in serde_json::Deserializer::from_str(printed).into_iter::<Package>() {
        packages.push(
            package
                .map_err(|why| format!("`go list` printed something else than packages: {why}"))?,
        );
    }
    let mut listed = Listed::default();
    for package in &packages {
        let mine = match &package.module {
            None => !package.standard,
            Some(module) => module.own(),
        };
        if !mine {
            listed
                .releases
                .extend(package.module.iter().map(Module::release));
            listed.foreign_code(package);
        } else if !package.test_main(&packages) {
            listed.own.push(package.own()?);
        }
    }
    Ok(listed)
}

impl Listed {
    /// Notes the code of `package`, which is not the person's own, that a C compiler or Go's
    /// assembler builds.
    fn foreign_code(&mut self, package: &Package) {
        let path = || {
            package
                .import_path
                .split(" [")
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        if package.standard {
            if package.has("CgoFiles") {
                self.standard_cgo.get_or_insert_with(path);
            }
        } else if let Some(sources) = assembly::Sources::of(package) {
            self.releases.insert(sources.release());
            self.assembly.push(sources);
        } else if let Some(builds) = package.native() {
            self.foreign
                .get_or_insert_with(|| format!("`{}` {builds}", path()));
        }
    }
}

impl Package {
    /// Whether the list of files `list` names any.
    fn has(&self, list: &str) -> bool {
        let names = self.files.get(list).and_then(serde_json::Value::as_array);
        names.is_some_and(|names| !names.is_empty())
    }

    /// The code beside Go that the package builds, when it builds any.
    fn native(&self) -> Option<&'static str> {
        let found = NATIVE.iter().find(|(list, _)| self.has(list));
        found.map(|(_, builds)| *builds)
    }

    /// Whether the package is the program Go writes to run the tests of another, `p.test` for
    /// package `p`: a `main` package in `p`'s folder built from one source of Go's own cache and
    /// nothing else. A command of the person's own may have such a name too.
    fn test_main(&self, packages: &[Package]) -> bool {
        let Some(tested) = self.import_path.strip_suffix(".test") else {
            return false;
        };
        let lists = self
            .files
            .iter()
            .filter(|(_, names)| names.as_array().is_some_and(|names| !names.is_empty()));
        let only = lists.map(|(list, _)| list.as_str()).collect::<Vec<_>>() == ["GoFiles"];
        let synthetic = self
            .files
            .get("GoFiles")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|names| match &names[..] {
                [name] => name
                    .as_str()
                    .is_some_and(|name| Path::new(name).is_absolute()),
                _ => false,
            });
        let beside = |other: &Package| {
            let path = other.import_path.split(" [").next().unwrap_or_default();
            path == tested && other.dir == self.dir
        };
        self.name == "main" && only && synthetic && packages.iter().any(beside)
    }

    fn own(&self) -> Result<Own, String> {
        let native = self.native();
        let mut files = Vec::new();
        for names in self.files.values() {
            let names: Vec<String> = serde_json::from_value(names.clone())
                .map_err(|_| "`go list` gave a package's files in an unknown form")?;
            files.extend(names.into_iter().map(|name| self.dir.join(name)));
        }
        // A test variant is named `p [p.test]`.
        let path = self.import_path.split(" [").next().unwrap_or_default();
        let module = self.module.as_ref();
        Ok(Own {
            path: path.to_owned(),
            module: module.map_or(self.dir.as_path(), Module::folder).to_owned(),
            go_mod: module.and_then(Module::go_mod).map(Path::to_owned),
            files,
            native,
            dir: self.dir.clone(),
        })
    }
}
