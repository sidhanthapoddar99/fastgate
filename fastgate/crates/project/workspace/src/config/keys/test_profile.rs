//! The Cargo test-profile fields fastgate can override.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};
use std::fmt;
use std::marker::PhantomData;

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

    fn from_bool<E: de::Error>(v: bool) -> Result<Self, E> {
        Err(E::invalid_type(de::Unexpected::Bool(v), &Self::EXPECTED))
    }

    fn from_i64<E: de::Error>(v: i64) -> Result<Self, E> {
        Err(E::invalid_type(de::Unexpected::Signed(v), &Self::EXPECTED))
    }

    fn from_u64<E: de::Error>(v: u64) -> Result<Self, E> {
        Err(E::invalid_type(
            de::Unexpected::Unsigned(v),
            &Self::EXPECTED,
        ))
    }

    fn from_str_val<E: de::Error>(v: &str) -> Result<Self, E> {
        Err(E::invalid_value(de::Unexpected::Str(v), &Self::EXPECTED))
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
                U::from_bool(v).map(ProfileValue::Value)
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                U::from_i64(v).map(ProfileValue::Value)
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                U::from_u64(v).map(ProfileValue::Value)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "project" {
                    Ok(ProfileValue::Project)
                } else {
                    U::from_str_val(v).map(ProfileValue::Value)
                }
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

/// `[rust.test.profile]`: overrides for Cargo's default test profile. Use `"project"` to undo a
/// lower file's override and let Cargo use the project's own setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProfileSection {
    /// Optimization level: `"project"`, 0 through 3, or `"s"` or `"z"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<ProfileValue<OptLevel>>,
    /// Debug information level: `"project"`, 0, 1, 2, false, true, `"none"`,
    /// `"line-directives-only"`, `"line-tables-only"`, `"limited"`, or `"full"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<ProfileValue<DebugInfo>>,
    /// Whether Cargo requests incremental compilation: `"project"`, true, or false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incremental: Option<ProfileValue<bool>>,
}

impl ProfileSection {
    /// Converts configured overrides (turning `"project"` into no override) into the effective
    /// Cargo profile overrides.
    pub fn to_effective(self) -> TestProfile {
        TestProfile {
            opt_level: self.opt_level.and_then(ProfileValue::into_option),
            debug: self.debug.and_then(ProfileValue::into_option),
            incremental: self.incremental.and_then(ProfileValue::into_option),
        }
        .normalized()
    }
}

/// Overrides for the default Cargo test profile. Omitted fields keep Cargo's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestProfile {
    /// Optimization level: 0 through 3, or "s" or "z".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<OptLevel>,
    /// Debug information level. Use 0, 1, 2, false, true, "none", "line-directives-only",
    /// "line-tables-only", "limited", or "full".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<DebugInfo>,
    /// Whether Cargo requests incremental compilation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incremental: Option<bool>,
}

impl TestProfile {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    pub fn is_empty_ref(&self) -> bool {
        self.is_empty()
    }

    /// Equivalent Cargo spellings share a build and a test result.
    pub(crate) fn normalized(self) -> Self {
        use DebugInfo::{Flag, Level, Named};
        Self {
            debug: self.debug.map(|debug| match debug {
                Flag(false) | Named(DebugName::None) => Level(0),
                Named(DebugName::Limited) => Level(1),
                Flag(true) | Named(DebugName::Full) => Level(2),
                other => other,
            }),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum OptLevel {
    Level(
        #[serde(deserialize_with = "level::<3, _>")]
        #[cfg_attr(feature = "schema", schemars(range(max = 3)))]
        u8,
    ),
    Size(SizeMode),
}

impl ProfileScalar for OptLevel {
    const EXPECTED: &'static str = "\"project\", 0, 1, 2, 3, \"s\" or \"z\"";

    fn from_i64<E: de::Error>(v: i64) -> Result<Self, E> {
        match u8::try_from(v) {
            Ok(n @ 0..=3) => Ok(Self::Level(n)),
            _ => Err(E::invalid_value(de::Unexpected::Signed(v), &Self::EXPECTED)),
        }
    }

    fn from_u64<E: de::Error>(v: u64) -> Result<Self, E> {
        match u8::try_from(v) {
            Ok(n @ 0..=3) => Ok(Self::Level(n)),
            _ => Err(E::invalid_value(
                de::Unexpected::Unsigned(v),
                &Self::EXPECTED,
            )),
        }
    }

    fn from_str_val<E: de::Error>(v: &str) -> Result<Self, E> {
        match v {
            "s" => Ok(Self::Size(SizeMode::S)),
            "z" => Ok(Self::Size(SizeMode::Z)),
            _ => Err(E::invalid_value(de::Unexpected::Str(v), &Self::EXPECTED)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum SizeMode {
    S,
    Z,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum DebugInfo {
    Level(
        #[serde(deserialize_with = "level::<2, _>")]
        #[cfg_attr(feature = "schema", schemars(range(max = 2)))]
        u8,
    ),
    Flag(bool),
    Named(DebugName),
}

impl ProfileScalar for DebugInfo {
    const EXPECTED: &'static str = "\"project\", 0, 1, 2, false, true, \"none\", \"line-directives-only\", \"line-tables-only\", \"limited\" or \"full\"";

    fn from_bool<E: de::Error>(v: bool) -> Result<Self, E> {
        Ok(Self::Flag(v))
    }

    fn from_i64<E: de::Error>(v: i64) -> Result<Self, E> {
        match u8::try_from(v) {
            Ok(n @ 0..=2) => Ok(Self::Level(n)),
            _ => Err(E::invalid_value(de::Unexpected::Signed(v), &Self::EXPECTED)),
        }
    }

    fn from_u64<E: de::Error>(v: u64) -> Result<Self, E> {
        match u8::try_from(v) {
            Ok(n @ 0..=2) => Ok(Self::Level(n)),
            _ => Err(E::invalid_value(
                de::Unexpected::Unsigned(v),
                &Self::EXPECTED,
            )),
        }
    }

    fn from_str_val<E: de::Error>(v: &str) -> Result<Self, E> {
        match v {
            "none" => Ok(Self::Named(DebugName::None)),
            "line-directives-only" => Ok(Self::Named(DebugName::LineDirectivesOnly)),
            "line-tables-only" => Ok(Self::Named(DebugName::LineTablesOnly)),
            "limited" => Ok(Self::Named(DebugName::Limited)),
            "full" => Ok(Self::Named(DebugName::Full)),
            _ => Err(E::invalid_value(de::Unexpected::Str(v), &Self::EXPECTED)),
        }
    }
}

impl ProfileScalar for bool {
    const EXPECTED: &'static str = "\"project\", true or false";

    fn from_bool<E: de::Error>(v: bool) -> Result<Self, E> {
        Ok(v)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum DebugName {
    None,
    LineDirectivesOnly,
    LineTablesOnly,
    Limited,
    Full,
}

fn level<'de, const MAX: u8, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let n = u8::deserialize(d)?;
    if n <= MAX {
        Ok(n)
    } else {
        Err(de::Error::invalid_value(
            de::Unexpected::Unsigned(n.into()),
            &"a Cargo profile level",
        ))
    }
}
