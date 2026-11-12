//! kumo syncs files in the home directory through a git repository, encrypting secrets before they
//! are committed.

mod error;

pub use error::{Error, Result};
