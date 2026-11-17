//! Adding one home file to the data repository.

use crate::Result;
use crate::data::entry::{Encryption, EntryId};
use crate::fs::home::HomePath;
use crate::ops::files::{self, Changes, NewFile};
use crate::sync::{Ctx, Prompts, Session};

/// Encrypts the whole home file `path` into the data repository and commits it locally, as
/// [`files::apply`] does. `None` when the user cancels.
pub fn add(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    path: &HomePath,
) -> Result<Option<EntryId>> {
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![NewFile {
            path: path.clone(),
            encryption: Encryption::File,
        }],
    };
    let applied = files::apply(ctx, session, prompts, &changes)?;
    Ok(applied.map(|applied| applied.added[0].0))
}
