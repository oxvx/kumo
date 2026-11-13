//! kumo syncs files in the home directory through a git repository, encrypting secrets before they
//! are committed.

pub mod config;
pub mod crypto;
pub mod data;
pub mod env;
mod error;
pub mod fs;
pub mod git;
pub mod ops;
pub mod state;
pub mod sync;

pub use error::{Error, Result};
