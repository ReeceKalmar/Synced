//! Wake the reconciler on local writes or account-wide Drive change hints.
//! Reece Kalmar
//! Last modified: December 4 2026
use anyhow::Result;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags, WatchFlags},
};
use std::{fs, path::Path, time::Duration};

/// Watch existing directories; rebuild before reconciling after a hint.
pub struct LocalWatch {
    /// Single queue shared by all watched directories.
    fd: OwnedFd,
}
impl LocalWatch {
    /// Arm each directory before inspecting its children. Do not follow symlinks.
    pub fn new(root: &Path) -> Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let flags = WatchFlags::ONLYDIR
            | WatchFlags::DONT_FOLLOW
            | WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF
            | WatchFlags::MOVED_FROM
            | WatchFlags::MOVED_TO
            | WatchFlags::MODIFY
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::ATTRIB;
        let mut dirs = vec![root.to_owned()];
        while let Some(dir) = dirs.pop() {
            inotify::add_watch(&fd, &dir, flags)?;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if !entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".synced-drive-")
                    && entry.file_type()?.is_dir()
                {
                    dirs.push(entry.path());
                }
            }
        }
        Ok(Self { fd })
    }
    /// Block until the deadline or first hint, then batch writes for at most 150 ms.
    /// Any queued event, including overflow, requests a complete reconciliation.
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        let mut fds = [PollFd::new(&self.fd, PollFlags::IN)];
        let timeout = Timespec::try_from(timeout)?;
        if poll(&mut fds, Some(&timeout))? == 0 {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(150));
        // Bound drain work even if a producer never stops. Remaining events wake the next pass.
        let mut buf = [0u8; 8192];
        for _ in 0..16 {
            match rustix::io::read(&self.fd, &mut buf[..]) {
                Ok(_) => (),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }
}

/// In-memory changes cursor; a restart always requests a fresh baseline scan.
#[derive(Default)]
pub struct DriveHints {
    /// Cursor from the last completely consumed change list.
    token: Option<String>,
}
/// Receive only the fields needed to schedule a scan, never object contents.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    /// Objects changed anywhere in My Drive, not necessarily in this pair.
    changes: Vec<serde::de::IgnoredAny>,
    /// Continuation for the same poll.
    next_page_token: Option<String>,
    /// Cursor for a later poll, supplied only on the final page.
    new_start_page_token: Option<String>,
}
impl DriveHints {
    /// Poll with the caller's authenticated GET builder. True means reconcile, not mutate.
    /// On error run a full pass and retry later; transient failures preserve the old cursor.
    pub fn poll(
        &mut self,
        get: impl Fn(&str) -> reqwest::blocking::RequestBuilder,
        send: impl Fn(reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response>,
    ) -> Result<bool> {
        use anyhow::{Context, ensure};
        let Some(mut token) = self.token.clone() else {
            let data: serde_json::Value = send(
                get("/drive/v3/changes/startPageToken").query(&[("fields", "startPageToken")]),
            )?
            .error_for_status()?
            .json()?;
            let start = data["startPageToken"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("missing startPageToken")?;
            self.token = Some(start.to_owned());
            return Ok(true);
        };
        let mut seen = std::collections::HashSet::new();
        let mut dirty = false;
        loop {
            ensure!(seen.insert(token.clone()), "repeated changes page token");
            let reply = send(get("/drive/v3/changes").query(&[
                ("pageToken", token.as_str()),
                ("fields", "nextPageToken,newStartPageToken,changes(fileId)"),
                ("pageSize", "1000"),
            ]))
            .and_then(|r| Ok(r.error_for_status()?));
            if reply
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<reqwest::Error>())
                .and_then(|e| e.status())
                .is_some_and(|s| matches!(s.as_u16(), 400 | 410))
            {
                self.token = None;
            }
            let page: Page = reply?.json()?;
            dirty |= !page.changes.is_empty();
            match (page.next_page_token, page.new_start_page_token) {
                (Some(next), None) if !next.is_empty() => token = next,
                (None, Some(start)) if !start.is_empty() => {
                    self.token = Some(start);
                    return Ok(dirty);
                }
                _ => anyhow::bail!("invalid changes pagination"),
            }
        }
    }
}
