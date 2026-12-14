use super::error;
use fastgate_diag::Location;
use std::path::Path;

#[test]
fn a_build_error_has_its_place_and_its_code() {
    let root = Path::new("/w");
    let said = |line: &str| error(root, line).unwrap();
    let one = said(
        "/w/T/T.cs(1,28): error CS0117: 'L' has no 'Y' [/w/T/T.csproj::TargetFramework=net8.0]",
    );
    assert_eq!(one.text, "error CS0117: 'L' has no 'Y'");
    assert_eq!(one.place, Some(Location::file("T/T.cs").at(1, 28)));
    let one = said("  /w/T/T.csproj : error NU1101: Unable to find package X. [/w/A.sln]");
    assert_eq!(one.text, "error NU1101: Unable to find package X.");
    assert_eq!(one.place, Some(Location::file("T/T.csproj")));
    let one = said("/sdk/a.targets(5,3): error MSB4018: The task failed [/w/T/T.csproj]");
    assert_eq!(one.place, Some(Location::file("/sdk/a.targets").at(5, 3)));
    let one = said("MSBUILD : error MSB1009: Project file does not exist.");
    assert_eq!(one.place, None);
}

#[test]
fn what_a_test_prints_is_no_build_error() {
    for line in [
        "a.cs(1,2): error CS0117: printed by a test of a compiler",
        "/w/T.cs(3): error TESTERROR: A.B (1ms): Error Message: no [/w/T.csproj]",
        "/w/T.cs(1,2): warning CS0168: unused [/w/T.csproj]",
        "  Error Message:",
        "it said: error in [/w/T.csproj]",
        "",
    ] {
        assert_eq!(error(Path::new("/w"), line), None, "{line}");
    }
}
