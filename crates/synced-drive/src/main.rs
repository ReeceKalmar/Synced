//! Poll a local directory and a Google Drive folder without propagating deletions.
//! Reece Kalmar
//! Last modified: December 4 2026
#![deny(unsafe_code, missing_docs)]
mod conflict_copy;
mod oauth;
mod pace;
pub mod watch_schedule;
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use reqwest::blocking::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
/// Check the private namespace used by staging, Drive backups and history recovery.
pub fn is_reserved(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".synced-drive-")
}
/// Drive folder MIME marker.
const FOLDER: &str = "application/vnd.google-apps.folder";
/// Bound memory usage for ordinary file transfers.
const LIMIT: u64 = 64 * 1024 * 1024;
/// Select the Drive pair and operation; the caller supplies the local root.
#[derive(clap::Args)]
pub struct DriveArgs {
    /// Private directory outside the tree, dedicated to this sync pair.
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// Drive folder ID (root means My Drive).
    #[arg(long, default_value = "root")]
    remote_folder_id: String,
    /// Preview only; never change either side or state.
    #[arg(long, global = true)]
    dry_run: bool,
    /// Operation to perform.
    #[command(subcommand)]
    command: Cmd,
}
/// Supported commands.
#[derive(Subcommand)]
enum Cmd {
    /// Authorize a desktop OAuth client via a loopback browser redirect.
    Auth,
    /// Reconcile once.
    #[command(alias = "one-shot")]
    Once,
    /// Reconcile repeatedly, including after transient failures.
    Watch {
        /// Seconds between Drive change polls and failed-pass retries.
        #[arg(long, default_value_t = 60)]
        interval: u64,
    },
}
/// A verified path binding (folder marker or SHA-256 digest).
#[derive(Default, Deserialize, Serialize)]
struct Entry {
    /// Immutable Drive object ID.
    id: String,
    /// Last verified shared content.
    digest: String,
}
/// Persist diagnostic information without replaying a stale operation.
#[derive(Default, Serialize, Deserialize)]
struct Retry {
    /// Failed attempts since the last successful observation.
    attempts: u64,
    /// Most recent error; never includes request headers or bodies.
    error: String,
}
/// Describe one local name displaced by a verified download.
#[derive(Serialize, Deserialize)]
struct Replacement {
    /// Private sibling directory containing the original name.
    backup: String,
    /// Drive ID observed before starting the replacement.
    id: String,
    /// Agreed digest before moving the local entry.
    before: String,
    /// Verified digest of the incoming bytes.
    after: String,
}
/// Crash-persistent mapping bound to one local/remote pair.
#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    /// Canonical local path.
    root: PathBuf,
    /// Device and inode of the directory used to establish this baseline.
    root_dev: u64,
    root_ino: u64,
    /// Endpoint and folder identity.
    remote: String,
    /// Stable account identifier returned by Drive about.get.
    account: Option<String>,
    /// Verified baseline by relative path.
    files: BTreeMap<String, Entry>,
    /// Reserved Drive IDs for retriable creates.
    pending: BTreeMap<String, String>,
    /// Immutable siblings keyed by a digest of the source identity, baseline and bytes.
    #[serde(default)]
    conflict_copies: BTreeMap<String, conflict_copy::Intent>,
    /// Intent saved before moving a local file out of the way.
    #[serde(default)]
    replacements: BTreeMap<String, Replacement>,
    /// Per-path retry diagnostics; all retries re-plan from current evidence.
    #[serde(default)]
    retries: BTreeMap<String, Retry>,
}
/// Metadata returned by files.list and files.get.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Remote {
    /// Stable object ID.
    id: String,
    /// Drive display name.
    name: String,
    /// Drive media type.
    mime_type: String,
    /// Drive's checksum, absent on unsupported files.
    sha256_checksum: Option<String>,
    /// Current parent IDs, checked immediately before editing.
    parents: Option<Vec<String>>,
    /// Trashed objects must never be edited.
    trashed: Option<bool>,
}
/// One page of children.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    /// Child metadata.
    files: Vec<Remote>,
    /// Opaque continuation token.
    next_page_token: Option<String>,
    /// Incomplete results are not safe for planning.
    incomplete_search: Option<bool>,
}
/// Client, pair state and scan flags for one pass.
struct Sync {
    /// HTTP transport with no redirects.
    http: Client,
    /// Shared Drive request pacing and retry deadline.
    pace: pace::Pace,
    /// Trusted endpoint.
    host: String,
    /// Ephemeral access token.
    token: String,
    /// Ledger destination.
    state: PathBuf,
    /// In-memory state.
    db: Ledger,
    /// Simulation flag.
    dry: bool,
    /// Issues encountered during traversal.
    issues: usize,
    /// Reject aliases and cycles across folders.
    visited: BTreeSet<String>,
}
/// Request only fields used to verify uploads and conditional updates.
const FIELDS: &str = "id,name,mimeType,sha256Checksum,parents,trashed";
/// Permit conditional remote edits only on the isolated loopback fixture endpoint.
fn conditional_updates(host: &str, opted_in: bool) -> bool {
    opted_in
        && reqwest::Url::parse(host)
            .is_ok_and(|u| u.scheme() == "http" && u.host_str() == Some("127.0.0.1"))
}
/// Accept exactly one nonempty quoted opaque revision, never a wildcard or list.
fn strong_tag(tag: &str) -> bool {
    tag.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .is_some_and(|s| {
            !s.is_empty() && s.bytes().all(|b| b == 0x21 || (0x23..=0x7e).contains(&b))
        })
}
/// Pin the directory used for both identity checks and traversal.
fn open_dir(dir: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?)
}
/// Open without following symlinks or blocking on a concurrently substituted FIFO.
fn read_local(p: &Path) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    ensure!(f.metadata()?.is_file(), "not a regular file");
    bytes(f)
}
/// Compute a lowercase SHA-256 content identifier.
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// Validate a Drive ID before interpolation in URL or query.
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
/// Persist JSON using fsync, atomic replacement and directory fsync.
fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("missing parent")?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
/// Limit response or file size even if its reported size is wrong.
fn bytes(r: impl Read) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    r.take(LIMIT + 1).read_to_end(&mut b)?;
    ensure!(b.len() as u64 <= LIMIT, "file exceeds 64 MiB");
    Ok(b)
}
impl Sync {
    /// Authenticate a relative Drive API request.
    fn req(&self, m: reqwest::Method, path: &str) -> RequestBuilder {
        self.http
            .request(m, format!("{}{path}", self.host))
            .bearer_auth(&self.token)
    }
    /// Persist the current ledger unless simulating.
    fn save(&self) -> Result<()> {
        if !self.dry {
            save(&self.state.join("ledger.json"), &self.db)?;
        }
        Ok(())
    }
    /// Record a checksum only after both sides match.
    fn adopt(&mut self, key: &str, r: &Remote, digest: &str) -> Result<()> {
        self.db.files.insert(
            key.into(),
            Entry {
                id: r.id.clone(),
                digest: digest.into(),
            },
        );
        self.db.pending.remove(key);
        self.db.replacements.remove(key);
        self.save()
    }
    /// Report a nonfatal conflict; leave both sides intact.
    fn issue(&mut self, key: &str, msg: &str) {
        self.issues += 1;
        eprintln!("conflict {key:?}: {msg}");
    }
    /// Enumerate all pages before making any decisions in a folder.
    fn list(&self, id: &str) -> Result<BTreeMap<String, Vec<Remote>>> {
        let mut names: BTreeMap<String, Vec<Remote>> = BTreeMap::new();
        let mut token = String::new();
        let mut seen = BTreeSet::new();
        loop {
            ensure!(seen.insert(token.clone()), "repeated page token");
            let mut req = self.req(reqwest::Method::GET, "/drive/v3/files").query(&[
                ("q", format!("'{id}' in parents and trashed = false")),
                (
                    "fields",
                    "nextPageToken,incompleteSearch,files(id,name,mimeType,sha256Checksum)".into(),
                ),
                ("pageSize", "1000".into()),
            ]);
            if !token.is_empty() {
                req = req.query(&[("pageToken", &token)]);
            }
            let page: Page = self.pace.send(req, true)?.json()?;
            ensure!(page.incomplete_search != Some(true), "incomplete listing");
            for r in page.files {
                ensure!(valid_id(&r.id), "invalid Drive object ID");
                names.entry(r.name.clone()).or_default().push(r);
            }
            match page.next_page_token {
                None => break,
                Some(t) => token = t,
            }
        }
        Ok(names)
    }
    /// Scan a directory and reconcile its children.
    fn walk(&mut self, pinned: File, prefix: &str, id: &str) -> Result<()> {
        ensure!(
            self.visited.insert(id.into()),
            "cycle or duplicate folder ID"
        );
        let dir = &PathBuf::from(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&pinned)
        ));
        let remote = self.list(id)?;
        let mut names: BTreeSet<_> = remote.keys().cloned().collect();
        for key in self.db.replacements.keys() {
            if let Some(name) = key.strip_prefix(prefix)
                && !name.contains('/')
            {
                names.insert(name.to_owned());
            }
        }
        for ent in fs::read_dir(dir)? {
            let name = ent?.file_name();
            if is_reserved(&name) {
                continue;
            }
            match name.into_string() {
                Ok(name) => {
                    names.insert(name);
                }
                Err(name) => eprintln!("skipped non-UTF8 local name {name:?} in {prefix:?}"),
            }
        }
        let mut folded = BTreeMap::new();
        for n in &names {
            *folded.entry(n.to_lowercase()).or_insert(0usize) += 1;
        }
        for name in names {
            let key = format!("{prefix}{name}");
            if folded[&name.to_lowercase()] > 1 {
                self.issue(&key, "case collision");
                continue;
            }
            if self.known_conflict_sibling(&name, id, remote.get(&name)) {
                continue;
            }
            if is_reserved(name.as_ref()) && !remote.contains_key(&name) {
                continue;
            }
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
                || is_reserved(name.as_ref())
            {
                self.issue(&key, "reserved or unsafe name");
                continue;
            }
            let path = dir.join(&name);
            let rs = remote.get(&name).map(Vec::as_slice).unwrap_or_default();
            if rs.len() > 1 {
                self.issue(&key, "duplicate remote name");
                continue;
            }
            let meta = match path.symlink_metadata() {
                Ok(m) => Some(m),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            if let Err(e) = self.item(&path, &key, id, &name, meta, rs.first()) {
                self.issues += 1;
                let msg = format!("{e:#}");
                eprintln!("retry {key:?}: {msg}");
                let retry = self.db.retries.entry(key).or_default();
                retry.attempts = retry.attempts.saturating_add(1);
                retry.error = msg;
                self.save()?;
            } else if self.db.retries.remove(&key).is_some() {
                self.save()?;
            }
        }
        Ok(())
    }
    /// Create or reuse a journaled ID before sending any potentially ambiguous create.
    fn reserve(&mut self, key: &str) -> Result<String> {
        if let Some(id) = self.db.pending.get(key) {
            ensure!(valid_id(id), "invalid journal ID");
            return Ok(id.clone());
        }
        let id = self.generate_id()?;
        self.db.pending.insert(key.into(), id.clone());
        self.save()?;
        Ok(id)
    }
    /// Generate an unused Drive object ID; caller persists it before first write.
    fn generate_id(&self) -> Result<String> {
        let j: serde_json::Value = self
            .pace
            .send(
                self.req(reqwest::Method::GET, "/drive/v3/files/generateIds")
                    .query(&[("count", "1"), ("space", "drive")]),
                true,
            )?
            .json()?;
        let id = j["ids"][0]
            .as_str()
            .filter(|s| valid_id(s))
            .context("missing generated ID")?
            .to_owned();
        Ok(id)
    }
    /// Retrieve stable metadata and a strong ETag for a conditional edit.
    fn fresh(&self, r: &Remote) -> Result<(Remote, String)> {
        let resp = self.pace.send(
            self.req(reqwest::Method::GET, &format!("/drive/v3/files/{}", r.id))
                .query(&[("fields", FIELDS)]),
            true,
        )?;
        let tag = resp
            .headers()
            .get("etag")
            .and_then(|s| s.to_str().ok())
            .filter(|s| strong_tag(s))
            .context("no strong ETag; refusing update")?
            .to_owned();
        Ok((resp.json()?, tag))
    }
    /// Resolve a saved displacement without overwriting any current local entry.
    fn recover(&mut self, path: &Path, key: &str, remote: Option<&Remote>) -> Result<()> {
        let Some(intent) = self.db.replacements.get(key) else {
            return Ok(());
        };
        let base = self
            .db
            .files
            .get(key)
            .context("replacement lacks baseline")?;
        ensure!(
            base.id == intent.id
                && base.digest == intent.before
                && remote.is_some_and(|r| r.id == base.id && r.mime_type != FOLDER),
            "replacement identity changed"
        );
        ensure!(
            intent.backup.starts_with(".synced-drive-backup-") && valid_id(&intent.backup[1..]),
            "invalid backup name"
        );
        let parent = path.parent().context("missing directory")?;
        let pinned = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent.join(&intent.backup))?;
        let backup = PathBuf::from(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&pinned)
        ))
        .join(path.file_name().context("missing file name")?);
        let current = match path.symlink_metadata() {
            Ok(_) => Some(hash(&read_local(path)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let displaced = match backup.symlink_metadata() {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if displaced {
            ensure!(
                hash(&read_local(&backup)?) == intent.before,
                "backup changed; manual recovery required"
            );
        }
        if current.is_none() {
            ensure!(displaced, "missing verified backup");
            ensure!(!self.dry, "would restore the verified local backup");
            // Do not expose the backup inode to later writes through the public name.
            let original = read_local(&backup)?;
            ensure!(
                hash(&original) == intent.before,
                "backup changed during recovery"
            );
            let mut restored = tempfile::Builder::new()
                .prefix(".synced-drive-tmp-")
                .tempfile_in(parent)?;
            restored.write_all(&original)?;
            restored.as_file().sync_all()?;
            restored.persist_noclobber(path)?;
            ensure!(
                hash(&read_local(path)?) == intent.before,
                "restored backup changed"
            );
        } else if current.as_ref() != Some(&intent.before) {
            ensure!(
                displaced
                    && current.as_ref() == Some(&intent.after)
                    && remote.and_then(|r| r.sha256_checksum.as_ref()) == current.as_ref(),
                "replacement diverged; retained local file and backup"
            );
        }
        if !self.dry {
            File::open(parent)?.sync_all()?;
        }
        self.db.replacements.remove(key);
        self.save()
    }
    /// Handle one unambiguous path in a pinned directory snapshot.
    fn item(
        &mut self,
        path: &Path,
        key: &str,
        parent: &str,
        name: &str,
        local: Option<fs::Metadata>,
        remote: Option<&Remote>,
    ) -> Result<()> {
        let local = if self.db.replacements.contains_key(key) {
            self.recover(path, key, remote)?;
            Some(path.symlink_metadata()?)
        } else {
            local
        };
        let base = self.db.files.get(key);
        if base.is_some() && (remote.is_none() || local.is_none()) {
            self.issue(
                key,
                "previously synchronized side missing; no deletion or resurrection",
            );
            return Ok(());
        }
        if let Some(r) = remote {
            if self.db.conflict_copies.values().any(|op| op.id == r.id)
                || base.is_some_and(|b| b.id != r.id)
                || self.db.pending.get(key).is_some_and(|id| id != &r.id)
                || self.db.files.iter().any(|(k, v)| k != key && v.id == r.id)
            {
                self.issue(key, "remote identity changed or moved");
                return Ok(());
            }
            if r.mime_type != FOLDER
                && (r.mime_type.starts_with("application/vnd.google-apps.")
                    || !r
                        .sha256_checksum
                        .as_ref()
                        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                self.issue(key, "unsupported remote type or missing SHA-256");
                return Ok(());
            }
        }
        if local.as_ref().is_some_and(|m| !m.is_dir() && !m.is_file()) {
            self.issue(key, "symlink or special file");
            return Ok(());
        }
        let folder = local.as_ref().is_some_and(|m| m.is_dir())
            || remote.is_some_and(|r| r.mime_type == FOLDER);
        if folder
            && (local.as_ref().is_some_and(|m| !m.is_dir())
                || remote.is_some_and(|r| r.mime_type != FOLDER))
            || base.is_some_and(|b| (b.digest == FOLDER) != folder)
        {
            self.issue(key, "file/folder mismatch");
            return Ok(());
        }
        if folder {
            let r = if let Some(r) = remote {
                if local.is_none() {
                    println!("mkdir local {key:?}");
                    if self.dry {
                        return Ok(());
                    }
                    fs::create_dir(path)?;
                }
                r.clone()
            } else {
                println!("mkdir remote {key:?}");
                if self.dry {
                    return Ok(());
                }
                let id = self.reserve(key)?;
                let r:Remote=self.pace.send(self.req(reqwest::Method::POST,"/drive/v3/files").query(&[("fields",FIELDS)]).json(&serde_json::json!({"id":id,"parents":[parent],"name":name,"mimeType":FOLDER})),false)?.json()?;
                ensure!(
                    r.id == id && r.name == name && r.mime_type == FOLDER,
                    "folder verification failed"
                );
                r
            };
            self.adopt(key, &r, FOLDER)?;
            return self.walk(open_dir(path)?, &format!("{key}/"), &r.id);
        }
        let data = local.as_ref().map(|_| read_local(path)).transpose()?;
        let lh = data.as_ref().map(|b| hash(b));
        let rh = remote.and_then(|r| r.sha256_checksum.as_deref());
        if let (Some(r), Some(l)) = (remote, lh.as_deref())
            && Some(l) == rh
        {
            if base.is_none_or(|b| b.digest != l) {
                println!("adopt {key:?}");
                self.adopt(key, r, l)?;
            }
            return Ok(());
        }
        if let (Some(b), Some(r), Some(base)) = (&data, remote, base)
            && lh.as_deref() != Some(base.digest.as_str())
            && !conditional_updates(
                &self.host,
                env::var("SYNCED_DRIVE_TEST_VERIFIED_IF_MATCH").as_deref() == Ok("1"),
            )
        {
            return self.conflict_copy(key, parent, r, b);
        }
        if let Some(b) = &data
            && (remote.is_none() || base.is_some_and(|v| Some(v.digest.as_str()) == rh))
        {
            println!("upload {key:?}");
            if self.dry {
                return Ok(());
            }
            let digest = lh.as_deref().unwrap();
            let (expected_id, req) = if let Some(r) = remote {
                let (now, etag) = self.fresh(r)?;
                ensure!(
                    now.trashed == Some(false)
                        && now
                            .parents
                            .as_ref()
                            .is_some_and(|p| p.iter().any(|id| id == parent))
                        && now.id == r.id
                        && now.name == name
                        && now.mime_type == r.mime_type
                        && now.sha256_checksum == r.sha256_checksum,
                    "remote changed before update"
                );
                (
                    r.id.clone(),
                    self.req(
                        reqwest::Method::PATCH,
                        &format!("/upload/drive/v3/files/{}", r.id),
                    )
                    .query(&[("uploadType", "media"), ("fields", FIELDS)])
                    .header("If-Match", etag)
                    .header("Content-Type", "application/octet-stream")
                    .body(b.clone()),
                )
            } else {
                let id = self.reserve(key)?;
                let metadata = serde_json::json!({"id":id,"parents":[parent],"name":name});
                let boundary = format!("sync-{}", hash(b));
                let mut body=format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
                body.extend(b);
                body.extend(format!("\r\n--{boundary}--\r\n").bytes());
                (
                    id,
                    self.req(reqwest::Method::POST, "/upload/drive/v3/files")
                        .query(&[("uploadType", "multipart"), ("fields", FIELDS)])
                        .header(
                            "Content-Type",
                            format!("multipart/related; boundary={boundary}"),
                        )
                        .body(body),
                )
            };
            let r: Remote = self.pace.send(req, false)?.json()?;
            ensure!(
                r.id == expected_id
                    && r.name == name
                    && r.sha256_checksum.as_deref() == Some(digest),
                "uploaded metadata/checksum mismatch"
            );
            ensure!(
                hash(&read_local(path)?) == digest,
                "local changed during upload"
            );
            return self.adopt(key, &r, digest);
        }
        if let Some(r) = remote
            && (local.is_none() || base.is_some_and(|v| Some(v.digest.as_str()) == lh.as_deref()))
        {
            println!("download {key:?}");
            if self.dry {
                return Ok(());
            }
            let expected = rh.unwrap();
            let b = bytes(self.pace.send(
                self.req(
                    reqwest::Method::GET,
                    &format!("/drive/v3/files/{}?alt=media", r.id),
                ),
                true,
            )?)?;
            ensure!(hash(&b) == expected, "download checksum mismatch");
            let dir = path.parent().unwrap();
            let mut tmp = tempfile::Builder::new()
                .prefix(".synced-drive-tmp-")
                .tempfile_in(dir)?;
            tmp.write_all(&b)?;
            tmp.as_file().sync_all()?;
            if let Some(old) = lh {
                let backup = tempfile::Builder::new()
                    .prefix(".synced-drive-backup-")
                    .tempdir_in(dir)?
                    .keep()
                    .join(name);
                File::open(dir)?.sync_all()?;
                self.db.replacements.insert(
                    key.into(),
                    Replacement {
                        backup: backup
                            .parent()
                            .unwrap()
                            .file_name()
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .into(),
                        id: r.id.clone(),
                        before: old.clone(),
                        after: expected.into(),
                    },
                );
                self.save()?;
                rustix::fs::renameat_with(
                    rustix::fs::CWD,
                    path,
                    rustix::fs::CWD,
                    &backup,
                    rustix::fs::RenameFlags::NOREPLACE,
                )?;
                File::open(backup.parent().unwrap())?.sync_all()?;
                File::open(dir)?.sync_all()?;
                println!(
                    "previous local copy: {key:?} in {:?}",
                    backup.parent().unwrap().file_name().unwrap()
                );
                if hash(&read_local(&backup)?) != old {
                    bail!("local changed; backup retained, refusing replacement");
                }
            }
            tmp.persist_noclobber(path)?;
            File::open(dir)?.sync_all()?;
            ensure!(
                hash(&read_local(path)?) == expected,
                "local changed after download"
            );
            return self.adopt(key, r, expected);
        }
        self.issue(
            key,
            "different content without an unambiguous shared baseline",
        );
        Ok(())
    }
}
/// Run an authenticated Drive command against the selected root.
/// For each applied traversal, `before` supplies a guard; `after` receives it and
/// whether the traversal completed without conflicts. Previews invoke neither hook.
pub fn run<G>(
    root: &Path,
    a: DriveArgs,
    before: impl Fn(&File) -> Result<G>,
    after: impl Fn(G, bool) -> Result<()>,
) -> Result<()> {
    ensure!(
        !matches!(a.command, Cmd::Watch { interval: 0 }),
        "interval must be positive"
    );
    ensure!(valid_id(&a.remote_folder_id), "invalid folder ID");
    let root = root.canonicalize()?;
    ensure!(root.is_dir(), "root must exist");
    let state = a.state_dir.unwrap_or_else(|| {
        PathBuf::from(env::var_os("HOME").unwrap_or_default())
            .join(".local/state/synced-drive")
            .join(hash(root.as_os_str().as_encoded_bytes()))
    });
    let state = std::path::absolute(state)?;
    ensure!(
        !state
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir)),
        "state path may not contain '..'"
    );
    let mut p = state.as_path();
    while !p.exists() {
        p = p.parent().context("state path")?;
    }
    let state = p.canonicalize()?.join(state.strip_prefix(p)?);
    ensure!(
        !state.starts_with(&root) && !root.starts_with(&state),
        "state and sync root must be disjoint"
    );
    let _lock = if !a.dry_run {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&state)?;
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(state.join("lock"))?;
        f.try_lock().context("another sync holds the lock")?;
        Some(f)
    } else {
        None
    };
    let test = env::var_os("SYNCED_DRIVE_TEST_SERVER").is_some();
    let host: String = match env::var("SYNCED_DRIVE_TEST_SERVER") {
        Ok(url) => {
            let u = reqwest::Url::parse(&url)?;
            ensure!(
                u.scheme() == "http"
                    && u.host_str() == Some("127.0.0.1")
                    && u.path() == "/"
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && u.username().is_empty()
                    && u.password().is_none(),
                "test server must be IPv4 loopback"
            );
            url.trim_end_matches('/').to_owned()
        }
        Err(env::VarError::NotPresent) => "https://www.googleapis.com".into(),
        Err(e) => return Err(e.into()),
    };
    let issuer = if test {
        format!("{host}/token")
    } else {
        "https://oauth2.googleapis.com/token".into()
    };
    let authorize = if test {
        format!("{host}/authorize")
    } else {
        "https://accounts.google.com/o/oauth2/v2/auth".into()
    };
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(90))
        .build()?;
    if matches!(a.command, Cmd::Auth) {
        ensure!(!a.dry_run, "auth cannot be simulated");
        return oauth::login(&http, &state, &issuer, &authorize, test);
    }
    let mut s = Sync {
        http,
        pace: Default::default(),
        host,
        token: String::new(),
        state,
        db: Ledger::default(),
        dry: a.dry_run,
        issues: 0,
        visited: BTreeSet::new(),
    };
    let binding = format!("{}/{}", s.host, a.remote_folder_id);
    s.db = match File::open(s.state.join("ledger.json")) {
        Ok(f) => serde_json::from_reader(f).context(
            "invalid ledger or missing root identity; preserve the old ledger and use a new state directory after verifying both trees",
        )?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let meta = open_dir(&root)?.metadata()?;
            Ledger {
                root: root.clone(),
                root_dev: meta.dev(),
                root_ino: meta.ino(),
                remote: binding.clone(),
                ..Default::default()
            }
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(
        s.db.root == root && s.db.remote == binding,
        "ledger belongs to another sync pair"
    );
    let interval = match a.command {
        Cmd::Watch { interval } => Some(Duration::from_secs(interval)),
        _ => None,
    };
    let mut hints = watch_schedule::DriveHints::default();
    let mut local = None;
    let mut last_poll = None;
    let safety = Duration::from_secs(3600);
    loop {
        s.visited.clear();
        s.issues = 0;
        let pass = (|| -> Result<()> {
            let pinned = open_dir(&root).context("cannot verify root identity")?;
            let meta = pinned.metadata()?;
            ensure!(
                meta.dev() == s.db.root_dev && meta.ino() == s.db.root_ino,
                "local root identity changed; refusing sync"
            );
            s.token = if test {
                "test-token".into()
            } else if let Ok(t) = env::var("SYNCED_DRIVE_ACCESS_TOKEN") {
                t
            } else {
                oauth::refresh(&s.http, &s.state, &issuer)?
            };
            let who: serde_json::Value = s
                .pace
                .send(
                    s.req(reqwest::Method::GET, "/drive/v3/about")
                        .query(&[("fields", "user(permissionId)")]),
                    true,
                )?
                .json()?;
            let account = who["user"]["permissionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("missing Drive account identity")?;
            ensure!(
                s.db.account.as_deref().is_none_or(|v| v == account),
                "authenticated account changed"
            );

            if interval.is_some() {
                // Establish the initial cursor before scanning; later polls use the same account.
                if last_poll.is_none() {
                    if hints
                        .poll(|p| s.req(reqwest::Method::GET, p), |r| s.pace.send(r, true))
                        .is_err()
                    {
                        eprintln!("Drive change hints unavailable; falling back to a full scan");
                    }
                    last_poll = Some(std::time::Instant::now());
                }
                local = match watch_schedule::LocalWatch::new(&root) {
                    Ok(w) => Some(w),
                    Err(e) => {
                        eprintln!("local change hints unavailable: {e}; polling instead");
                        None
                    }
                };
            }
            let folder: Remote = s
                .pace
                .send(
                    s.req(
                        reqwest::Method::GET,
                        &format!("/drive/v3/files/{}", a.remote_folder_id),
                    )
                    .query(&[("fields", FIELDS)]),
                    true,
                )?
                .json()?;
            ensure!(
                valid_id(&folder.id) && folder.trashed == Some(false) && folder.mime_type == FOLDER,
                "requested root is not an accessible active folder"
            );
            if s.db.account.is_none() {
                s.db.account = Some(account.to_owned());
                s.save()?;
            }
            // Keep the history guard until all successful siblings have been recorded,
            // even when another path fails in this pass. Never write history for previews.
            let guard = (!s.dry).then(|| before(&pinned)).transpose()?;
            let result = s.walk(pinned, "", &folder.id);
            if let Some(guard) = guard {
                after(guard, result.is_ok() && s.issues == 0)?;
            }
            result?;
            ensure!(s.issues == 0, "unresolved conflicts");
            Ok(())
        })();
        let Some(interval) = interval else {
            return pass;
        };
        if let Err(e) = pass {
            eprintln!("{e:#}; retrying on next scan");
            std::thread::sleep(interval);
            // A retry already requires a scan. Rebaseline first to cover the failed pass.
            last_poll = None;
            hints = Default::default();
            continue;
        }
        let scanned = std::time::Instant::now();
        loop {
            let since_poll = last_poll
                .expect("successful watch pass attempted a poll")
                .elapsed();
            if since_poll >= interval {
                let changed =
                    hints.poll(|p| s.req(reqwest::Method::GET, p), |r| s.pace.send(r, true));
                last_poll = Some(std::time::Instant::now());
                match changed {
                    Ok(true) => break,
                    Err(_) => {
                        eprintln!("Drive change hints unavailable; falling back to a full scan");
                        break;
                    }
                    Ok(false) if local.is_none() => break,
                    Ok(false) => (),
                }
            }
            if scanned.elapsed() >= safety {
                break;
            }
            let wait = interval
                .saturating_sub(last_poll.unwrap().elapsed())
                .min(safety.saturating_sub(scanned.elapsed()));
            if let Some(w) = &local {
                match w.wait(wait) {
                    Ok(true) => break,
                    Ok(false) => (),
                    Err(e) => {
                        eprintln!("local watcher failed: {e}; polling instead");
                        local = None;
                    }
                }
            } else {
                std::thread::sleep(wait);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// A metadata ETag does not prove that a production media upload honors If-Match.
    #[test]
    fn unverified_production_updates_are_disabled() {
        assert!(!conditional_updates("https://www.googleapis.com", true));
        assert!(!conditional_updates(
            "http://127.0.0.1.evil.test:8000",
            true
        ));
        assert!(!conditional_updates("http://127.0.0.1:8000", false));
        assert!(conditional_updates("http://127.0.0.1:8000", true));
    }
    /// A list of entity tags is not one strong revision token.
    #[test]
    fn reject_malformed_revision_tags() {
        for value in ["*", "W/\"v\"", "\"a\", \"b\"", "\"\"", "\""] {
            assert!(!strong_tag(value));
        }
        assert!(strong_tag("\"v1\""));
    }
}
