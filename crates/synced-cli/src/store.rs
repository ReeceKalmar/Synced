//! Open per-root state without traversing symbolic links.
//! Reece Kalmar
//! Last modified: December 4 2026

use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat};
use std::{
    env,
    ffi::OsStr,
    fs::File,
    os::fd::AsRawFd,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

/// Pin a directory inode for subsequent single-component operations.
pub(crate) struct Dir(
    /// Open directory descriptor.
    pub(crate) File,
);
impl Dir {
    /// Expose the pinned inode to APIs which take a path instead of an fd.
    pub(crate) fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.0.as_raw_fd()).into()
    }
    /// Open one child directory, optionally creating it with private permissions.
    pub(crate) fn child(&self, name: &OsStr, create: bool) -> Result<Self> {
        ensure!(
            Path::new(name).file_name() == Some(name),
            "invalid directory component"
        );
        if create {
            match mkdirat(&self.0, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => self.0.sync_all()?,
                Err(rustix::io::Errno::EXIST) => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self(
            openat(
                &self.0,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?
            .into(),
        ))
    }
    /// Open each absolute path component independently, rejecting links and parent steps.
    fn absolute(path: &Path, create: bool) -> Result<Self> {
        ensure!(path.is_absolute(), "expected absolute path");
        let mut dir = Self(
            openat(
                CWD,
                "/",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?
            .into(),
        );
        for c in path.components() {
            match c {
                Component::RootDir | Component::CurDir => (),
                Component::Normal(n) => dir = dir.child(n, create)?,
                _ => bail!("parent components not supported"),
            }
        }
        Ok(dir)
    }
}

/// Hold both the selected directory and its exclusively locked history directory.
pub(crate) struct Repo {
    /// Root to scan and restore.
    pub(crate) root: Dir,
    /// Private history directory, also serving as an advisory lock.
    pub(crate) state: Dir,
}
impl Repo {
    /// Initialize or reopen history bound to the root path, device and inode.
    pub(crate) fn open(path: &Path, init: bool) -> Result<Self> {
        let root = Dir::absolute(&env::current_dir()?.join(path), false)?;
        let path = std::fs::read_link(root.path())?;
        let meta = root.0.metadata()?;
        let mut hash = blake3::Hasher::new();
        hash.update(&meta.dev().to_le_bytes());
        hash.update(&meta.ino().to_le_bytes());
        hash.update(path.as_os_str().as_bytes());
        let state = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or(
                PathBuf::from(env::var_os("HOME").context("HOME unset")?).join(".local/state"),
            )
            .join("synced/history-v1");
        ensure!(
            state.is_absolute() && !state.starts_with(&path) && !path.starts_with(&state),
            "state must be outside tracked root"
        );
        let parent = Dir::absolute(&state, init)?;
        let key = hash.finalize().to_hex().to_string();
        if init {
            mkdirat(&parent.0, key.as_str(), Mode::from_raw_mode(0o700))
                .context("cannot initialize root")?;
            parent.0.sync_all()?;
        }
        let state = parent
            .child(key.as_ref(), false)
            .context("root not initialized")?;
        state.0.try_lock().context("history is busy")?;
        Ok(Self { root, state })
    }
}
