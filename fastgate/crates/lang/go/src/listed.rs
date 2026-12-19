//! The packages that `go list -deps -test` prints for the test programs of a target, read the one
//! way that a pass's key and `fastgate check` both need: which of them are the person's own, where
//! each lies and what it is built from, and which build C, SWIG or assembly code beside Go.

mod assembly;
pub(crate) mod package;

use package::{Module, Package};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The fields that `go list` prints: with every list of the files that a package is built from.
pub(crate) const FILES: &[&str] = &[
    "-json=ImportPath,Name,Dir,Standard,Module,GoFiles,CgoFiles,CFiles,\
CXXFiles,MFiles,HFiles,FFiles,SFiles,SwigFiles,SwigCXXFiles,SysoFiles,\
EmbedFiles,EmbedPatterns,TestEmbedPatterns,XTestEmbedPatterns",
];

/// The runner asks for imports, including those of tests. Leave them out of the size-limited
/// pass probe, which only reads file names.
pub(crate) const IMPORTS: &[&str] = &[
    "-json=ImportPath,Name,Dir,Standard,Module,Imports,CgoFiles,SwigFiles,\
SwigCXXFiles,GoFiles,TestImports,XTestImports",
];

/// List the packages of the test programs and their dependencies, with the output the caller reads.
pub(crate) fn args<'a>(
    packages: &'a [String],
    format: &'static [&'static str],
) -> impl Iterator<Item = &'a str> {
    ["list", "-deps", "-test"]
        .into_iter()
        .chain(format.iter().copied())
        .chain(packages.iter().map(String::as_str))
}

/// The lists whose files a C compiler or Go's assembler reads, with what the package builds. Go
/// names only the files of the package's own folder, and its build cache does not see a header
/// that such code includes from anywhere else.
const NATIVE: [(&str, &str); 4] = [
    ("CgoFiles", "builds C code with cgo"),
    ("SwigFiles", "builds C code with SWIG"),
    ("SwigCXXFiles", "builds C++ code with SWIG"),
    ("SFiles", "builds assembly"),
];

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
    /// Non-standard dependency packages with their directory and listed files, so locally vendored
    /// packages join the pass key's exact files without walking unrelated vendor content.
    pub(crate) foreign_packages: Vec<(PathBuf, Vec<PathBuf>)>,
    /// Whether any own package declares `//go:embed` patterns (which can match files inside
    /// `testdata`, `.`-, or `_`-prefixed directories).
    pub(crate) has_embeds: bool,
}

/// The packages in what `go list` printed.
pub(crate) fn read(printed: &str) -> Result<Listed, String> {
    let packages = Package::read(printed)?;
    let mut listed = Listed::default();
    for package in &packages {
        if !package.standard {
            listed.has_embeds |= package.has_embeds();
        }
        if !package.own() {
            listed
                .releases
                .extend(package.module.iter().map(Module::release));
            listed.foreign_code(package);
            if !package.standard && !package.dir.as_os_str().is_empty() {
                listed
                    .foreign_packages
                    .push((package.dir.clone(), package.all_files()));
            }
        } else if !package.test_main(&packages) {
            listed.own.push(package.inputs());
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
        let only = self
            .files
            .iter()
            .flatten()
            .all(|(list, names)| list == "GoFiles" || names.is_empty());
        let synthetic = matches!(self.names("GoFiles"), [name] if Path::new(name).is_absolute());
        let beside = |other: &Package| {
            let path = other.import_path.split(" [").next().unwrap_or_default();
            path == tested && other.dir == self.dir
        };
        self.name == "main" && only && synthetic && packages.iter().any(beside)
    }

    fn all_files(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .flat_map(|files| files.values())
            .flatten()
            .map(|name| self.dir.join(name))
            .collect()
    }

    fn inputs(&self) -> Own {
        let native = self.native();
        let files = self.all_files();
        // A test variant is named `p [p.test]`.
        let path = self.import_path.split(" [").next().unwrap_or_default();
        let module = self.module.as_ref();
        Own {
            path: path.to_owned(),
            module: module.map_or(self.dir.as_path(), Module::folder).to_owned(),
            go_mod: module.and_then(Module::go_mod).map(Path::to_owned),
            files,
            native,
            dir: self.dir.clone(),
        }
    }
}
