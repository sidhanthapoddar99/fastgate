//! The keys of every file in `.fastgate/` and in fastgate's home, one module for each kind of file.
//! These types are the one definition of a file: the loader reads them, the JSON Schemas are
//! generated from them, and `config explain` prints their doc comments. A comment that starts a
//! sentence with "Normal:" gives the value a key has when nobody writes it.

pub mod boundary;
pub mod home;
pub mod language;
pub mod project;
pub mod recipe;
pub mod resource;
pub mod rules;
pub mod skip;
pub mod words;
