//! Which packages Go does not key by all they are built from. Go hashes the files of a package's own
//! folder, so a changed header in any other folder leaves the old build in its cache.

/// Makes `go list` print the import path of each such package. Only C and assembly files include
/// others. The standard library belongs to the toolchain, which is in the key. A module in Go's
/// module cache never changes at one version, so its assembly is safe there, but its C can read
/// the headers the target's own environment points at.
pub(crate) const UNKEYED: &[&str] = &[
    "-f",
    "{{if not .Standard}}\
    {{if or .CgoFiles .SwigFiles .SwigCXXFiles}}{{.ImportPath}}\
    {{else if .SFiles}}\
    {{if not .Module}}{{.ImportPath}}\
    {{else if or .Module.Replace (not .Module.Version) (not .Module.Dir)}}{{.ImportPath}}{{end}}\
    {{end}}{{end}}",
];
