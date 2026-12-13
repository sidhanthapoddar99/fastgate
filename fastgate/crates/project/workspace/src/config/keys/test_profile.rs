//! The Cargo test-profile fields fastgate can override across own crates, dependencies, and named
//! packages.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::num::NonZeroU32;

/// A Cargo test-profile setting value: either `"project"` (pass no override so Cargo uses the
/// project's own setting) or an explicit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileValue<T> {
    Project,
    Value(T),
}

impl<T> ProfileValue<T> {
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Project => None,
            Self::Value(v) => Some(v),
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> ProfileValue<U> {
        match self {
            Self::Project => ProfileValue::Project,
            Self::Value(v) => ProfileValue::Value(f(v)),
        }
    }
}

impl<T: Serialize> Serialize for ProfileValue<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Project => serializer.serialize_str("project"),
            Self::Value(v) => v.serialize(serializer),
        }
    }
}

/// Scalar types accepted inside [`ProfileValue`], each with a clear expectation string so bad
/// values never leak an internal untagged-enum name.
pub trait ProfileScalar: Sized {
    const EXPECTED: &'static str;
    /// Whether some whole number is a value, so a wrong one is a bad value and not a wrong type.
    const TAKES_NUMBERS: bool = false;

    fn from_bool(_: bool) -> Option<Self> {
        None
    }

    fn from_number(_: i64) -> Option<Self> {
        None
    }

    fn from_name(_: &str) -> Option<Self> {
        None
    }
}

impl<'de, T: ProfileScalar> Deserialize<'de> for ProfileValue<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ProfileVisitor<U>(PhantomData<U>);

        impl<U: ProfileScalar> de::Visitor<'_> for ProfileVisitor<U> {
            type Value = ProfileValue<U>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(U::EXPECTED)
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                U::from_bool(v)
                    .map(ProfileValue::Value)
                    .ok_or_else(|| E::invalid_type(de::Unexpected::Bool(v), &self))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                let got = de::Unexpected::Signed(v);
                match U::from_number(v) {
                    Some(value) => Ok(ProfileValue::Value(value)),
                    None if U::TAKES_NUMBERS => Err(E::invalid_value(got, &self)),
                    None => Err(E::invalid_type(got, &self)),
                }
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "project" {
                    return Ok(ProfileValue::Project);
                }
                U::from_name(v)
                    .map(ProfileValue::Value)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Str(v), &self))
            }
        }

        deserializer.deserialize_any(ProfileVisitor(PhantomData))
    }
}

#[cfg(feature = "schema")]
impl<T: JsonSchema> JsonSchema for ProfileValue<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Owned(format!("ProfileValue_{}", T::schema_name()))
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let inner = generator.subschema_for::<T>();
        schemars::json_schema!({
            "anyOf": [
                {
                    "const": "project",
                    "description": "Pass no override; let Cargo use the project's own value."
                },
                inner
            ]
        })
    }
}

/// The fields one named crate's profile takes.
pub(in crate::config) const PACKAGE_PROFILE_FIELDS: &[&str] =
    &["opt-level", "debug", "codegen-units", "split-debuginfo"];

/// `[rust.test.profile.dependencies]` and `[rust.test.profile.package.<name>]`: per-crate profile
/// overrides (does not accept `incremental`, which Cargo applies only at the profile root).
// Resolved, `"project"` stays only where it undoes a wider override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "PackageProfileSection"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PackageProfile {
    /// Optimization level: `"project"`, 0 through 3, or `"s"` or `"z"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<ProfileValue<OptLevel>>,
    /// Debug information level: `"project"`, 0, 1, 2, false, true, `"none"`,
    /// `"line-directives-only"`, `"line-tables-only"`, `"limited"`, or `"full"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<ProfileValue<DebugInfo>>,
    /// Number of codegen units: `"project"` or a whole number above 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codegen_units: Option<ProfileValue<NonZeroU32>>,
    /// Split debuginfo mode: `"project"`, `"off"`, `"packed"`, or `"unpacked"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_debuginfo: Option<ProfileValue<SplitDebuginfo>>,
}

impl PackageProfile {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn normalize_debug(self) -> Self {
        Self {
            debug: self.debug.map(|v| v.map(normalize_debug_info)),
            ..self
        }
    }
}

/// `[rust.test.profile]`: overrides for Cargo's default test profile. Use `"project"` to undo a
/// lower file's override and let Cargo use the project's own setting.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProfileSection {
    /// Optimization level for own workspace crates whose level the project did not set:
    /// `"project"`, 0 through 3, or `"s"` or `"z"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<ProfileValue<OptLevel>>,
    /// Debug information level for every crate of the test build: `"project"`, 0, 1, 2, false,
    /// true, `"none"`, `"line-directives-only"`, `"line-tables-only"`, `"limited"`, or `"full"`.
    /// Defaults to `0` (debug info off). Set `"project"` to keep the project's Cargo setting, or
    /// pass `--set rust.test.profile.debug=project` or `line-tables-only` for one run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<ProfileValue<DebugInfo>>,
    /// Whether Cargo requests incremental compilation: `"project"`, true, or false. Also sets
    /// `CARGO_INCREMENTAL` for that Cargo call unless the target's own `env` sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incremental: Option<ProfileValue<bool>>,
    /// Number of codegen units for own workspace crates whose value the project did not set:
    /// `"project"` or a whole number above 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codegen_units: Option<ProfileValue<NonZeroU32>>,
    /// Split debuginfo mode for every crate of the test build: `"project"`, `"off"`, `"packed"`,
    /// or `"unpacked"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_debuginfo: Option<ProfileValue<SplitDebuginfo>>,
    /// Overrides for every non-build dependency crate outside the workspace.
    #[serde(default, skip_serializing_if = "PackageProfile::is_empty")]
    pub dependencies: PackageProfile,
    /// Overrides for named crates (own workspace crates or dependencies).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub package: BTreeMap<String, PackageProfile>,
}

/// Effective overrides for the default Cargo test profile across own crates, dependencies, and
/// named packages. Omitted fields keep Cargo's settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct TestProfile {
    /// Optimization level for own workspace crates: 0 through 3, or `"s"` or `"z"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<OptLevel>,
    /// Debug information level for every crate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<DebugInfo>,
    /// Whether Cargo requests incremental compilation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incremental: Option<bool>,
    /// Codegen units for own workspace crates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codegen_units: Option<NonZeroU32>,
    /// Split debuginfo mode for every crate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_debuginfo: Option<SplitDebuginfo>,
    /// Effective overrides for non-build dependencies outside the workspace.
    #[serde(skip_serializing_if = "PackageProfile::is_empty")]
    pub dependencies: PackageProfile,
    /// Effective overrides for named crates.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub package: BTreeMap<String, PackageProfile>,
}

impl TestProfile {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Equivalent Cargo spellings and redundant `"project"` markers collapse into one canonical
    /// form so equivalent runs share builds and stored passes.
    pub(crate) fn normalized(self) -> Self {
        let base_debug = self.debug.map(normalize_debug_info);
        let deps = normalize_deps(self.dependencies, base_debug, self.split_debuginfo);
        let package = normalize_packages(
            self.package,
            self.opt_level.is_some() || matches!(deps.opt_level, Some(ProfileValue::Value(_))),
            self.codegen_units.is_some()
                || matches!(deps.codegen_units, Some(ProfileValue::Value(_))),
            base_debug.is_some() || matches!(deps.debug, Some(ProfileValue::Value(_))),
            self.split_debuginfo.is_some()
                || matches!(deps.split_debuginfo, Some(ProfileValue::Value(_))),
        );
        Self {
            opt_level: self.opt_level,
            debug: base_debug,
            incremental: self.incremental,
            codegen_units: self.codegen_units,
            split_debuginfo: self.split_debuginfo,
            dependencies: deps,
            package,
        }
    }
}

fn normalize_deps(
    raw: PackageProfile,
    base_debug: Option<DebugInfo>,
    base_sd: Option<SplitDebuginfo>,
) -> PackageProfile {
    let mut deps = raw.normalize_debug();
    if deps.opt_level == Some(ProfileValue::Project) {
        deps.opt_level = None;
    }
    if deps.codegen_units == Some(ProfileValue::Project) {
        deps.codegen_units = None;
    }
    deps.debug = collapse_dep_field(deps.debug, base_debug);
    deps.split_debuginfo = collapse_dep_field(deps.split_debuginfo, base_sd);
    deps
}

fn collapse_dep_field<T: PartialEq>(
    dep: Option<ProfileValue<T>>,
    base: Option<T>,
) -> Option<ProfileValue<T>> {
    match (dep, base) {
        (Some(ProfileValue::Project), None) => None,
        (Some(ProfileValue::Value(dv)), Some(bv)) if dv == bv => None,
        (other, _) => other,
    }
}

fn normalize_packages(
    raw: BTreeMap<String, PackageProfile>,
    any_wide_opt: bool,
    any_wide_cgu: bool,
    any_wide_debug: bool,
    any_wide_sd: bool,
) -> BTreeMap<String, PackageProfile> {
    let parsed: Vec<(&str, &str, Option<&str>, &PackageProfile)> = raw
        .iter()
        .map(|(spec, pkg)| {
            let (name, ver) = split_package_spec(spec);
            (spec.as_str(), name, ver, pkg)
        })
        .collect();
    let keep_flags: Vec<(String, (bool, bool, bool, bool))> = parsed
        .iter()
        .map(|&(spec, name, ver, _)| {
            let mut flags = (false, false, false, false);
            for &(other_spec, other_name, other_ver, other_pkg) in &parsed {
                if other_spec == spec || other_name != name || !version_covers(other_ver, ver) {
                    continue;
                }
                flags.0 |= matches!(other_pkg.opt_level, Some(ProfileValue::Value(_)));
                flags.1 |= matches!(other_pkg.codegen_units, Some(ProfileValue::Value(_)));
                flags.2 |= matches!(other_pkg.debug, Some(ProfileValue::Value(_)));
                flags.3 |= matches!(other_pkg.split_debuginfo, Some(ProfileValue::Value(_)));
            }
            (spec.to_owned(), flags)
        })
        .collect();
    let keep_map: BTreeMap<String, (bool, bool, bool, bool)> = keep_flags.into_iter().collect();
    raw.into_iter()
        .filter_map(|(name, pkg)| {
            let broader = keep_map
                .get(&name)
                .copied()
                .unwrap_or((false, false, false, false));
            let mut pkg = pkg.normalize_debug();
            drop_inert_project(&mut pkg.opt_level, any_wide_opt || broader.0);
            drop_inert_project(&mut pkg.codegen_units, any_wide_cgu || broader.1);
            drop_inert_project(&mut pkg.debug, any_wide_debug || broader.2);
            drop_inert_project(&mut pkg.split_debuginfo, any_wide_sd || broader.3);
            (!pkg.is_empty()).then_some((name, pkg))
        })
        .collect()
}

fn split_package_spec(spec: &str) -> (&str, Option<&str>) {
    let tail = spec.rsplit_once('#').map_or(spec, |(_, t)| t);
    if let Some((name, ver)) = tail.split_once('@').or_else(|| tail.split_once(':'))
        && !name.is_empty()
        && !ver.is_empty()
    {
        return (name, Some(ver));
    }
    (tail, None)
}

/// True when `broader` covers every version matched by `narrower` (a bare name covers every
/// version; `"0.2"` covers `"0.2"` and `"0.2.0"`).
fn version_covers(broader: Option<&str>, narrower: Option<&str>) -> bool {
    match (broader, narrower) {
        (None, Some(_)) => true,
        (Some(b), Some(n)) => {
            n == b || (n.starts_with(b) && n.as_bytes().get(b.len()) == Some(&b'.'))
        }
        _ => false,
    }
}

fn drop_inert_project<T>(slot: &mut Option<ProfileValue<T>>, any_wide: bool) {
    if !any_wide && matches!(slot, Some(ProfileValue::Project)) {
        *slot = None;
    }
}

pub(crate) fn normalize_debug_info(debug: DebugInfo) -> DebugInfo {
    use DebugInfo::{Flag, Level, Named};
    match debug {
        Flag(false) | Named(DebugName::None) => Level(0),
        Named(DebugName::Limited) => Level(1),
        Flag(true) | Named(DebugName::Full) => Level(2),
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum OptLevel {
    Level(#[cfg_attr(feature = "schema", schemars(range(max = 3)))] u8),
    Size(SizeMode),
}

impl ProfileScalar for OptLevel {
    const EXPECTED: &'static str = "\"project\", 0, 1, 2, 3, \"s\" or \"z\"";
    const TAKES_NUMBERS: bool = true;

    fn from_number(v: i64) -> Option<Self> {
        level(v, 3).map(Self::Level)
    }

    fn from_name(v: &str) -> Option<Self> {
        match v {
            "s" => Some(Self::Size(SizeMode::S)),
            "z" => Some(Self::Size(SizeMode::Z)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum SizeMode {
    S,
    Z,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum DebugInfo {
    Level(#[cfg_attr(feature = "schema", schemars(range(max = 2)))] u8),
    Flag(bool),
    Named(DebugName),
}

impl ProfileScalar for DebugInfo {
    const EXPECTED: &'static str = "\"project\", 0, 1, 2, false, true, \"none\", \"line-directives-only\", \"line-tables-only\", \"limited\" or \"full\"";
    const TAKES_NUMBERS: bool = true;

    fn from_bool(v: bool) -> Option<Self> {
        Some(Self::Flag(v))
    }

    fn from_number(v: i64) -> Option<Self> {
        level(v, 2).map(Self::Level)
    }

    fn from_name(v: &str) -> Option<Self> {
        Some(Self::Named(match v {
            "none" => DebugName::None,
            "line-directives-only" => DebugName::LineDirectivesOnly,
            "line-tables-only" => DebugName::LineTablesOnly,
            "limited" => DebugName::Limited,
            "full" => DebugName::Full,
            _ => return None,
        }))
    }
}

impl ProfileScalar for bool {
    const EXPECTED: &'static str = "\"project\", true or false";

    fn from_bool(v: bool) -> Option<Self> {
        Some(v)
    }
}

impl ProfileScalar for NonZeroU32 {
    const EXPECTED: &'static str = "\"project\" or a whole number above 0";
    const TAKES_NUMBERS: bool = true;

    fn from_number(v: i64) -> Option<Self> {
        u32::try_from(v).ok().and_then(NonZeroU32::new)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum DebugName {
    None,
    LineDirectivesOnly,
    LineTablesOnly,
    Limited,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum SplitDebuginfo {
    Off,
    Packed,
    Unpacked,
}

impl ProfileScalar for SplitDebuginfo {
    const EXPECTED: &'static str = "\"project\", \"off\", \"packed\" or \"unpacked\"";

    fn from_name(v: &str) -> Option<Self> {
        match v {
            "off" => Some(Self::Off),
            "packed" => Some(Self::Packed),
            "unpacked" => Some(Self::Unpacked),
            _ => None,
        }
    }
}

/// `v` as a Cargo profile level from 0 through `max`.
fn level(v: i64, max: u8) -> Option<u8> {
    u8::try_from(v).ok().filter(|n| *n <= max)
}
