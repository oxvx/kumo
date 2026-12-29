//! kumo syncs files in the home directory through a git repository, encrypting secrets before they
//! are committed.

#[cfg(not(target_os = "macos"))]
compile_error!("kumo supports macOS only");

pub mod config;
pub mod crypto;
mod curl;
pub mod data;
pub mod env;
mod error;
pub mod fs;
pub mod git;
pub mod ops;
pub mod proc;
pub mod state;
pub mod sync;
pub mod tui;
pub mod update;

pub use error::{Error, Result, Source};
