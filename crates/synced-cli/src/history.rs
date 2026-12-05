//! Store verified blobs, sorted directory trees and parent-linked commits.
//! Reece Kalmar
//! Last modified: December 4 2026

use super::store::{Dir, Repo};
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Mode, OFlags, openat};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

/// Exclude reserved Drive staging names at every depth, including non-UTF-8 names.
pub(crate) fn reserved(name: &OsStr) -> bool {
    synced_drive::is_reserved(name)
}

/// Identify a directory tree or regular file blob by its digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Entry {
    /// Reference a tree object.
    Dir(String),
    /// Reference a blob and its byte length.
    File(String, u64),
}
/// Index entries by native relative path for working-tree comparisons.
pub(crate) type Index = BTreeMap<PathBuf, Entry>;
/// Sort each directory by raw filename bytes.
type Tree = BTreeMap<Vec<u8>, Entry>;
/// Write big-endian name lengths, raw names, type tags and binary object IDs.
fn encode(tree: &Tree) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (name, entry) in tree {
        out.extend(u32::try_from(name.len())?.to_be_bytes());
        out.extend(name);
        let id = match entry {
            Entry::Dir(id) => {
                out.push(0);
                id
            }
            Entry::File(id, size) => {
                out.push(1);
                out.extend(size.to_be_bytes());
                id
            }
        };
        check(id)?;
        out.extend(hex::decode(id)?);
    }
    Ok(out)
}
/// Decode a verified directory record, rejecting malformed or duplicate entries.
fn decode(mut f: File) -> Result<Tree> {
    let mut t = Tree::new();
    loop {
        let mut len = [0; 4];
        if f.read(&mut len[..1])? == 0 {
            break;
        }
        f.read_exact(&mut len[1..])?;
        let n = u32::from_be_bytes(len);
        ensure!((1..=255).contains(&n), "invalid filename length");
        let mut name = vec![0; n as usize];
        f.read_exact(&mut name)?;
        let mut tag = [0];
        f.read_exact(&mut tag)?;
        let size = match tag[0] {
            0 => None,
            1 => {
                let mut b = [0; 8];
                f.read_exact(&mut b)?;
                Some(u64::from_be_bytes(b))
            }
            _ => bail!("invalid tree entry"),
        };
        let mut id = [0; 32];
        f.read_exact(&mut id)?;
        let id = hex::encode(id);
        let entry = match size {
            Some(size) => Entry::File(id, size),
            None => Entry::Dir(id),
        };
        ensure!(t.insert(name, entry).is_none(), "duplicate filename");
    }
    Ok(t)
}
/// Record an immutable version of a complete root.
#[derive(Serialize, Deserialize)]
pub(crate) struct Commit {
    /// Root tree digest.
    tree: String,
    /// Previous HEAD, if any.
    parent: Option<String>,
    /// Local operation origin.
    origin: String,
    /// Unix nanoseconds as a decimal string.
    time: String,
    /// User or restore message.
    message: String,
}
/// Check the grammar before using an object ID as a filename.
fn check(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64
            && id
                .bytes()
                .all(|n| n.is_ascii_digit() || (b'a'..=b'f').contains(&n)),
        "invalid object ID"
    );
    Ok(())
}
/// Open a regular file without following links or blocking on FIFOs.
pub(crate) fn file(dir: &Dir, n: &OsStr) -> Result<File> {
    ensure!(Path::new(n).file_name() == Some(n), "invalid filename");
    let f: File = openat(
        &dir.0,
        n,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into();
    ensure!(f.metadata()?.is_file(), "not a regular file: {n:?}");
    Ok(f)
}
/// Start a versioned domain-separated hash for metadata; blobs use plain BLAKE3.
fn hasher(kind: &str) -> blake3::Hasher {
    let mut h = blake3::Hasher::new();
    if kind != "blobs" {
        h.update(b"synced-v1\0");
        h.update(kind.as_bytes());
        h.update(&[0]);
    }
    h
}
/// Stream one source through the digest and optionally a staging file.
fn stream(mut src: impl Read, mut out: impl Write, kind: &str) -> Result<(String, u64)> {
    let mut h = hasher(kind);
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        size += n as u64;
    }
    Ok((h.finalize().to_hex().to_string(), size))
}
impl Repo {
    /// Read HEAD, distinguishing an empty history from a damaged reference.
    pub(crate) fn head(&self) -> Result<Option<String>> {
        match fs::symlink_metadata(self.state.path().join("HEAD")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            r => {
                r?;
                let id = io::read_to_string(file(&self.state, "HEAD".as_ref())?)?;
                check(&id)?;
                Ok(Some(id))
            }
        }
    }
    /// Stage an immutable object and verify any existing object before reuse.
    fn object(&self, kind: &str, src: impl Read, save: bool) -> Result<(String, u64)> {
        if !save {
            return stream(src, io::sink(), kind);
        }
        let dir = self.state.child(kind.as_ref(), true)?;
        let mut tmp = NamedTempFile::new_in(dir.path())?;
        let (id, size) = stream(src, &mut tmp, kind)?;
        tmp.as_file().sync_all()?;
        match tmp.persist_noclobber(dir.path().join(&id)) {
            Ok(_) => dir.0.sync_all()?,
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                self.verified(kind, &id)?;
            }
            Err(e) => return Err(e.error.into()),
        }
        Ok((id, size))
    }
    /// Check object bytes against the requested digest and rewind for reading.
    pub(crate) fn verified(&self, kind: &str, id: &str) -> Result<File> {
        check(id)?;
        let dir = self.state.child(kind.as_ref(), false)?;
        let mut f = file(&dir, id.as_ref()).with_context(|| format!("missing {kind}/{id}"))?;
        ensure!(
            stream(&mut f, io::sink(), kind)?.0 == id,
            "corrupt {kind}/{id}"
        );
        f.rewind()?;
        Ok(f)
    }
    /// Walk a pinned directory, rejecting symlinks and special files.
    fn walk(&self, dir: &Dir, base: &Path, index: &mut Index, save: bool) -> Result<String> {
        let mut tree = Tree::new();
        for item in fs::read_dir(dir.path())? {
            let item = item?;
            let name = item.file_name();
            if reserved(&name) {
                continue;
            }
            let path = base.join(&name);
            let ty = item.file_type()?;
            let entry = if ty.is_dir() {
                Entry::Dir(self.walk(&dir.child(&name, false)?, &path, index, save)?)
            } else if ty.is_file() {
                let f = file(dir, &name)?;
                let before = f.metadata()?;
                let (id, size) = self.object("blobs", &f, save)?;
                let after = f.metadata()?;
                ensure!(
                    before.modified()? == after.modified()? && size == after.len(),
                    "file changed during scan: {path:?}"
                );
                Entry::File(id, size)
            } else {
                bail!("unsupported entry: {path:?}")
            };
            tree.insert(name.as_bytes().to_vec(), entry.clone());
            index.insert(path, entry);
        }
        Ok(self.object("trees", &encode(&tree)?[..], save)?.0)
    }
    /// Produce a deterministic root digest and comparison index.
    pub(crate) fn scan(&self, save: bool) -> Result<(String, Index)> {
        let mut index = Index::new();
        let id = self.walk(&self.root, Path::new(""), &mut index, save)?;
        Ok((id, index))
    }
    /// Load one verified commit.
    fn record(&self, id: &str) -> Result<Commit> {
        Ok(serde_json::from_reader(self.verified("commits", id)?)?)
    }
    /// Expand one verified tree without accepting untrusted path components.
    fn expand(&self, id: &str, base: &Path, index: &mut Index) -> Result<()> {
        let tree: Tree = decode(self.verified("trees", id)?)?;
        for (name, entry) in tree {
            let raw = name;
            let n = OsStr::from_bytes(&raw);
            ensure!(
                Path::new(n).file_name() == Some(n) && !raw.contains(&0),
                "invalid stored name"
            );
            let p = base.join(n);
            match &entry {
                Entry::Dir(child) => self.expand(child, &p, index)?,
                Entry::File(blob, _) => check(blob)?,
            };
            index.insert(p, entry);
        }
        Ok(())
    }
    /// Retrieve a snapshot index; no commit means the empty baseline.
    pub(crate) fn index(&self, id: Option<&str>) -> Result<Index> {
        let mut i = Index::new();
        if let Some(id) = id {
            self.expand(&self.record(id)?.tree, Path::new(""), &mut i)?;
        }
        Ok(i)
    }
    /// Save a boundary only if it differs from HEAD, never changing transfer state.
    pub(crate) fn checkpoint(&self, origin: &str, message: &str) -> Result<()> {
        let previous = self.head()?.map(|id| self.record(&id)).transpose()?;
        if let Some(head) = &previous
            && self.scan(false)?.0 == head.tree
        {
            return Ok(());
        }
        let (tree, _) = self.scan(true)?;
        if previous.is_some_and(|head| head.tree == tree) {
            return Ok(());
        }
        self.publish(tree, message.into(), origin)?;
        Ok(())
    }
    /// Publish a complete tree by atomic replacement of the HEAD reference.
    pub(crate) fn publish(&self, tree: String, message: String, origin: &str) -> Result<String> {
        let parent = self.head()?;
        if let Some(id) = &parent {
            ensure!(self.record(id)?.tree != tree, "nothing to commit");
        }
        let record = Commit {
            tree,
            parent,
            origin: origin.into(),
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
                .to_string(),
            message,
        };
        let id = self
            .object("commits", &serde_json::to_vec(&record)?[..], true)?
            .0;
        let mut tmp = NamedTempFile::new_in(self.state.path())?;
        tmp.write_all(id.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.state.path().join("HEAD"))?;
        self.state.0.sync_all()?;
        Ok(id)
    }
    /// Print newest-first verified ancestry.
    pub(crate) fn log(&self) -> Result<()> {
        let mut next = self.head()?;
        while let Some(id) = next {
            let c = self.record(&id)?;
            println!("{id} {} {} {:?}", c.time, c.origin, c.message);
            next = c.parent;
        }
        Ok(())
    }
}
/// List changed names once, suppressing redundant directory-content changes.
pub(crate) fn changes<'a>(a: &'a Index, b: &'a Index) -> Vec<(&'a PathBuf, char)> {
    a.keys()
        .chain(b.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|p| match (a.get(p), b.get(p)) {
            (None, _) => Some((p, 'A')),
            (_, None) => Some((p, 'D')),
            (Some(Entry::Dir(_)), Some(Entry::Dir(_))) => None,
            (x, y) if x != y => Some((p, 'M')),
            _ => None,
        })
        .collect()
}

impl Repo {
    /// Rewrite just the ancestors of a restored file; reuse all other objects.
    pub(crate) fn graft(&self, head: &str, path: &Path, entry: &Entry) -> Result<String> {
        let mut next = Some(self.record(head)?.tree);
        let mut stack = Vec::new();
        for c in path.components() {
            let std::path::Component::Normal(n) = c else {
                bail!("invalid restore path")
            };
            let key = n.as_bytes().to_vec();
            let tree: Tree = if let Some(id) = next {
                decode(self.verified("trees", &id)?)?
            } else {
                Tree::new()
            };
            next = match tree.get(&key) {
                Some(Entry::Dir(id)) => Some(id.clone()),
                _ => None,
            };
            stack.push((tree, key));
        }
        let mut node = entry.clone();
        for (mut tree, key) in stack.into_iter().rev() {
            tree.insert(key, node);
            node = Entry::Dir(self.object("trees", &encode(&tree)?[..], true)?.0);
        }
        match node {
            Entry::Dir(id) => Ok(id),
            _ => bail!("empty restore path"),
        }
    }
}
