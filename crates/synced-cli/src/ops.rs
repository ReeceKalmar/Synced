//! Compare snapshots and apply selected file versions.
//! Reece Kalmar
//! Last modified: December 4 2026

use crate::{
    history::{self, Entry},
    store::{Dir, Repo},
};
use anyhow::{Result, ensure};
use std::{
    ffi::OsStr,
    io::Read,
    path::{Component, Path},
};

/// Open the verified parent directory for a validated relative filename.
fn parent<'a>(repo: &Repo, path: &'a Path, create: bool) -> Result<(Dir, &'a OsStr)> {
    let mut dir = Dir(repo.root.0.try_clone()?);
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(n) = part else {
            anyhow::bail!("expected root-relative filename")
        };
        if parts.peek().is_none() {
            return Ok((dir, n));
        }
        dir = dir.child(n, create)?;
    }
    anyhow::bail!("empty filename")
}
/// Read a small text candidate from history or the working directory.
fn text(repo: &Repo, p: &Path, entry: Option<&Entry>, work: bool) -> Result<Option<String>> {
    let Some(Entry::File(id, size)) = entry else {
        return Ok(Some(String::new()));
    };
    if *size > 1024 * 1024 {
        return Ok(None);
    }
    let f = if work {
        let (dir, n) = parent(repo, p, false)?;
        history::file(&dir, n)?
    } else {
        repo.verified("blobs", id)?
    };
    let mut data = Vec::new();
    f.take(size + 1).read_to_end(&mut data)?;
    ensure!(
        blake3::hash(&data).to_hex().as_str() == id,
        "changed while reading: {p:?}"
    );
    Ok(if data.contains(&0) {
        None
    } else {
        String::from_utf8(data).ok()
    })
}
/// Format a binary-side summary without interpreting its bytes as text.
fn summary(entry: Option<&Entry>) -> String {
    match entry {
        Some(Entry::File(id, size)) => format!("{size} bytes {id}"),
        Some(Entry::Dir(_)) => "directory".into(),
        None => "absent".into(),
    }
}
/// Compare two commits, or compare the given base (HEAD by default) to disk.
pub(crate) fn diff(repo: &Repo, from: Option<String>, to: Option<String>) -> Result<()> {
    let from = from.or(repo.head()?);
    let a = repo.index(from.as_deref())?;
    let b = match &to {
        Some(id) => repo.index(Some(id))?,
        None => repo.scan(false)?.1,
    };
    for (p, c) in history::changes(&a, &b) {
        println!("{c} {}", p.display());
        if let (Some(old), Some(new)) = (
            text(repo, p, a.get(p), false)?,
            text(repo, p, b.get(p), to.is_none())?,
        ) {
            print!(
                "{}",
                similar::TextDiff::from_lines(&old, &new)
                    .unified_diff()
                    .header(&format!("a/{}", p.display()), &format!("b/{}", p.display()))
            );
        } else {
            println!("{} -> {}", summary(a.get(p)), summary(b.get(p)));
        }
    }
    Ok(())
}

/// Install verified bytes and create a child of HEAD without staging unrelated edits.
pub(crate) fn restore(repo: &Repo, source: &str, path: &Path) -> Result<String> {
    use anyhow::Context;
    use rustix::fs::{RenameFlags, renameat_with};
    use std::{fs, io, os::unix::fs::PermissionsExt};
    ensure!(
        path.components()
            .all(|c| matches!(c, Component::Normal(n) if !history::reserved(n))),
        "expected relative path without parent components"
    );
    let head = repo.head()?.context("no commits")?;
    let base = repo.index(Some(&head))?;
    let source_tree = repo.index(Some(source))?;
    let target = source_tree
        .get(path)
        .context("path not present in source")?;
    let Entry::File(blob, _) = target else {
        anyhow::bail!("restore selects a regular file")
    };
    let (_, work) = repo.scan(false)?;
    ensure!(
        work.get(path) == base.get(path),
        "dirty destination: {path:?}"
    );
    ensure!(
        base.get(path) != Some(target),
        "file already matches requested commit"
    );
    ensure!(
        !matches!(base.get(path), Some(Entry::Dir(_))),
        "refusing to replace a directory"
    );
    for ancestor in path.ancestors().skip(1) {
        ensure!(
            !matches!(base.get(ancestor), Some(Entry::File(..))),
            "parent is a tracked file"
        );
    }
    let tree = repo.graft(&head, path, target)?;
    let mut src = repo.verified("blobs", blob)?;
    let (dir, n) = parent(repo, path, true)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".synced-drive-tmp-")
        .tempfile_in(dir.path())?;
    io::copy(&mut src, &mut temp)?;
    temp.as_file().sync_all()?;
    if let Some(Entry::File(expected, _)) = base.get(path) {
        // Use the destination's own filesystem, even when a subtree is a mount.
        let recovery = tempfile::Builder::new()
            .prefix(".synced-drive-restore-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(dir.path())?
            .keep();
        let label = recovery
            .file_name()
            .context("missing recovery directory name")?;
        let saved = path.with_file_name(label).join(n);
        let recovery = dir.child(label, false)?;
        renameat_with(&dir.0, n, &recovery.0, n, RenameFlags::NOREPLACE)?;
        eprintln!("previous local inode: {saved:?}");
        recovery.0.sync_all()?;
        dir.0.sync_all()?;
        let mut previous = history::file(&recovery, n)?;
        if blake3::Hasher::new()
            .update_reader(&mut previous)?
            .finalize()
            .to_hex()
            .as_str()
            != expected
        {
            // Relink the raced file only if nobody has recreated the public name.
            let _ = fs::hard_link(recovery.path().join(n), dir.path().join(n));
            anyhow::bail!("concurrent edit retained at {saved:?}; restore not published");
        }
        temp.persist_noclobber(dir.path().join(n))
            .with_context(|| {
                format!("restore not installed; previous inode retained at {saved:?}")
            })?;
        dir.0.sync_all()?;
        repo.publish(tree, format!("restore {source} {path:?}"), "restore")
    } else {
        temp.persist_noclobber(dir.path().join(n))?;
        dir.0.sync_all()?;
        repo.publish(tree, format!("restore {source} {path:?}"), "restore")
    }
}
