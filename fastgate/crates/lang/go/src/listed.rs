//! The packages that `go list -deps -test` prints for the test programs of a target, read the one
//! way that a pass's key and `fastgate check` both need: which of them are the person's own, where
//! each lies and what it is built from, and which can read files outside their folder that no tool
//! names.

use crate::wide::Module;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The fields that `go list` prints: with every list of the files that a package is built from.
pub(crate) const FIELDS: &str = "-json=ImportPath,Name,Dir,Standard,Module,GoFiles,CgoFiles,CFiles,\
CXXFiles,MFiles,HFiles,FFiles,SFiles,SwigFiles,SwigCXXFiles,SysoFiles,EmbedFiles";

/// The lists whose files a C compiler or Go's assembler reads, which can include a file of any
/// folder, with why a package that has one needs an entry of its own in the reads table. Go names
/// only the files of the package's own folder.
const INCLUDING: [(&str, &str); 4] = [
    (
        "CgoFiles",
        "uses cgo, whose C code can read files that no tool names",
    ),
    (
        "SwigFiles",
        "uses SWIG, whose code can read files that no tool names",
    ),
    (
        "SwigCXXFiles",
        "uses SWIG, whose code can read files that no tool names",
    ),
    (
        "SFiles",
        "has assembly, which can include files that no tool names",
    ),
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
    /// Why it needs an entry of its own in the reads table, when it does.
    pub(crate) promise: Option<&'static str>,
}

/// Every package that the test programs are built from.
#[derive(Default)]
pub(crate) struct Listed {
    pub(crate) own: Vec<Own>,
    /// The release of each module that is not the person's own. A released module is known by its
    /// version and its sum.
    pub(crate) releases: BTreeSet<String>,
    /// Why a package that is neither the person's own nor Go's may read files that no tool names:
    /// its C, SWIG or assembly code, whose own flags and the person's can name any folder.
    pub(crate) foreign: Option<String>,
    /// A package of Go's own that builds C code, with the C flags that the person may set.
    pub(crate) standard_cgo: Option<String>,
}

/// The packages in what `go list` printed.
pub(crate) fn read(printed: &str) -> Result<Listed, String> {
    let mut listed = Listed::default();
    for package in serde_json::Deserializer::from_str(printed).into_iter::<Package>() {
        let package = package
            .map_err(|why| format!("`go list` printed something else than packages: {why}"))?;
        let mine = match &package.module {
            None => !package.standard,
            Some(module) => module.own(),
        };
        // `p.test` is the program of package `p`. Go writes its source itself.
        let generated = package.name == "main" && package.import_path.ends_with(".test");
        if !mine {
            listed
                .releases
                .extend(package.module.iter().map(Module::release));
            listed.foreign_code(&package);
        } else if !generated {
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
        } else if let Some(why) = package.including() {
            self.foreign
                .get_or_insert_with(|| format!("`{}` {why}", path()));
        }
    }
}

impl Package {
    /// Whether the list of files `list` names any.
    fn has(&self, list: &str) -> bool {
        let names = self.files.get(list).and_then(serde_json::Value::as_array);
        names.is_some_and(|names| !names.is_empty())
    }

    /// Why the package can read files of any folder, when it can.
    fn including(&self) -> Option<&'static str> {
        let found = INCLUDING.iter().find(|(list, _)| self.has(list));
        found.map(|(_, why)| *why)
    }

    fn own(self) -> Result<Own, String> {
        let promise = self.including();
        let mut files = Vec::new();
        for names in self.files.into_values() {
            let names: Vec<String> = serde_json::from_value(names)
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
            promise,
            dir: self.dir,
        })
    }
}
