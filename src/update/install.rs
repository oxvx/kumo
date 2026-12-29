//! Replaces the running program with the one of the latest release.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::env::Env;
use crate::fs::{PendingDir, Permissions, atomic, root};
use crate::proc::{Limited, Limits, Running};
use crate::update::{Version, record, release};
use crate::{Error, Result};

/// The name of the program in the archive of a release.
const PROGRAM: &str = "kumo";

/// The `tar` of macOS, which has the options kumo gives.
const TAR: &str = "/usr/bin/tar";

const UNPACK_LIMITS: Limits = Limits {
    time: Duration::from_secs(60),
    stdout_bytes: 64 * 1024 * 1024,
};

const VERSION_LIMITS: Limits = Limits {
    time: Duration::from_secs(30),
    stdout_bytes: 1024,
};

/// How an update that did not fail ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Updated {
    /// The latest release is not above the running version.
    UpToDate,
    /// The program at `program` is now `version`.
    Installed { version: Version, program: PathBuf },
}

/// Replaces the file of the running program with the one of the latest release when that is newer,
/// and records the release as the latest one. When the program was started through a symlink, the
/// file it points to is replaced.
///
/// The archive must have the SHA-256 GitHub gives for it, and its program must run and name the
/// version of the release. Nothing is downloaded when the folder of the program cannot be written.
/// When this fails, the program is as it was before, unless only syncing its folder failed.
pub fn install_latest(env: &Env, running: &Running) -> Result<Updated> {
    let release = release::latest(env, running)?;
    let _ = record::checked(env, Some(release.version));
    if release.version <= Version::current() {
        return Ok(Updated::UpToDate);
    }
    let program = program(env)?;
    atomic::check_writable(program.parent().unwrap_or(&program))?;
    let paths = env.paths();
    root::create(&paths)?;
    let pending = PendingDir::create(&paths.tmp, root::UPDATE_PREFIX)?;
    let archive = pending.path().join("archive");
    let bytes = release.archive(env, running)?;
    std::fs::write(&archive, bytes).map_err(Error::io("write", &archive))?;
    let new = pending.path().join(PROGRAM);
    let bytes = unpack(&archive, running)?;
    let mode = Permissions::new(0o755)?;
    atomic::write(&new, &bytes, mode, pending.path())?;
    check_version(&new, release.version, running)?;
    if running.is_stopped() {
        return Err(Error::Quitting);
    }
    atomic::write(&program, &bytes, mode, &paths.tmp)?;
    Ok(Updated::Installed {
        version: release.version,
        program,
    })
}

/// The file of the running program, with symlinks resolved.
fn program(env: &Env) -> Result<PathBuf> {
    let not_found = || Error::io("find", Path::new(PROGRAM))(ErrorKind::NotFound.into());
    let exe = env.current_exe.as_deref().ok_or_else(not_found)?;
    exe.canonicalize().map_err(Error::io("find", exe))
}

/// The program in `archive`. `tar` writes the contents of a regular file only, so a link or a
/// folder named like the program gives nothing.
fn unpack(archive: &Path, running: &Running) -> Result<Vec<u8>> {
    let mut cmd = Command::new(TAR);
    cmd.arg("-xzOqnf")
        .arg(archive)
        .arg(PROGRAM)
        .stdin(Stdio::null());
    let limited = running
        .output_within(&mut cmd, UNPACK_LIMITS)
        .map_err(|source| Error::ToolSpawn {
            program: TAR,
            source,
        })?;
    match limited {
        Limited::Ended(out) if out.status.success() && !out.stdout.is_empty() => Ok(out.stdout),
        Limited::Stopped => Err(Error::Quitting),
        Limited::Ended(_) | Limited::TimedOut | Limited::TooMuchOutput => {
            Err(Error::BadRelease("its archive cannot be unpacked"))
        }
    }
}

/// Runs `program --version`, which must write `version`.
fn check_version(program: &Path, version: Version, running: &Running) -> Result<()> {
    let mut cmd = Command::new(program);
    cmd.arg("--version").stdin(Stdio::null());
    match running.output_within(&mut cmd, VERSION_LIMITS) {
        Ok(Limited::Ended(out)) if out.status.success() => {
            if out.stdout == format!("{PROGRAM} {version}\n").as_bytes() {
                Ok(())
            } else {
                Err(Error::BadRelease("its program is another version"))
            }
        }
        Ok(Limited::Stopped) => Err(Error::Quitting),
        _ => Err(Error::BadRelease("its program does not run on this Mac")),
    }
}
