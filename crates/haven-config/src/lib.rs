//! `config.toml` handling: pure parsing and validation (`parse`), built-in defaults, and file IO
//! (`io`: directory resolution, load with fallback, last-good copy, directory watcher).
//! `edit` changes the text of the file and nothing around the change; `save` writes it.
//!
//! Error classes:
//! - file level (syntax, type, unsupported version): `parse` returns `Err(issues)`, the file is
//!   rejected;
//! - menu / slot level (ranges, semantics, `.bat` placeholders, missing OS variant): the file
//!   loads and the affected menu or slot carries `disabled = Some(reason)`;
//! - unknown keys: warnings that name the key path.
//!
//! The texts written to the config folder are in `defaults`: the starter `config.toml` (once)
//! and `config-reference.toml` (at every start, through `io::write_reference`).

pub mod defaults;
pub mod edit;
mod exes;
mod fields;
pub mod io;
pub mod keys;
mod lines;
mod merge;
mod parse;
pub mod save;
mod validate;

pub use defaults::{CONFIG_REFERENCE_TOML, STARTER_CONFIG_TOML, builtin_default};
pub use exes::{checkable, dim_missing_executables};
pub use fields::{load_fields, save_fields};
pub use parse::{Parsed, parse};
