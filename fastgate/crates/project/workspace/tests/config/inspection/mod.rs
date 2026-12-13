// The JSON Schemas are generated only with the `schema` feature, which this crate turns on by
// default.
#[cfg(feature = "schema")]
mod key_effects;
#[cfg(feature = "schema")]
mod schema_agrees;
mod schema_feature;
#[cfg(feature = "schema")]
mod schemas;
mod show;
mod values;
