//! kumo syncs files in the home directory through a git repository, encrypting secrets before they
//! are committed.

pub mod crypto;
pub mod data;
pub mod env;
mod error;
pub mod fs;

pub use error::{Error, Result};
