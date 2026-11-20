//! Changing this machine's settings in `config.toml` while a [`Ctx`] is open. Neither change
//! takes the lock again: the open [`Ctx`] holds it.

use std::path::Path;

use crate::config::{Appearance, Config, MachineName};
use crate::env::Env;
use crate::sync::Ctx;
use crate::{Error, Result};

/// Saves `name` as the name of this machine, changing nothing else in `config.toml`, then makes
/// `ctx` use it. When the save fails, `ctx` keeps the old name.
pub fn rename(ctx: &mut Ctx, name: MachineName) -> Result<()> {
    update(&ctx.paths().config, |config| config.machine = name.clone())?;
    ctx.set_machine_name(name);
    Ok(())
}

/// Saves `theme` as the colors of the screens, changing nothing else in `config.toml`.
pub fn set_theme(ctx: &Ctx, theme: Appearance) -> Result<()> {
    update(&ctx.paths().config, |config| config.theme = Some(theme))
}

/// The theme saved in `config.toml` of the data repository of `env`, read without the lock.
/// `None` when the file is missing, unreadable or invalid; `Ctx::open` reports those errors.
pub fn stored_theme(env: &Env) -> Option<Appearance> {
    Config::load(&env.paths().config).ok().flatten()?.theme
}

/// Loads the config at `path`, applies `change` and saves it. [`Error::MachineNotSet`] when the
/// file does not exist.
fn update(path: &Path, change: impl FnOnce(&mut Config)) -> Result<()> {
    let mut config = Config::load(path)?.ok_or(Error::MachineNotSet)?;
    change(&mut config);
    config.save(path)
}
