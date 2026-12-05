//! Exercise local history against real Linux directories.
//! Reece Kalmar
//! Last modified: December 4 2026

use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

/// Run one command with isolated state and check its exit status.
fn cmd(base: &Path, root: &str, args: &[&str], ok: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_synced"))
        .args(args)
        .current_dir(base.join(root))
        .env("XDG_STATE_HOME", base.join("state"))
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Bind history to the selected directory, not its neighbors.
#[test]
fn isolated_init() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    fs::create_dir(b.join("one")).unwrap();
    fs::create_dir(b.join("two")).unwrap();
    cmd(b, "one", &["init"], true);
    cmd(b, "one", &["init"], false);
    cmd(b, "two", &["status"], false);
    assert_eq!(fs::read_dir(b.join("one")).unwrap().count(), 0);
}

/// Verify snapshot deduplication, atomic head updates and ordered history.
#[test]
fn commit_history() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    let root = b.join("one");
    fs::create_dir(&root).unwrap();
    cmd(b, "one", &["init"], true);
    for n in ["a", "b"] {
        fs::write(root.join(n), b"shared").unwrap();
    }
    fs::create_dir(root.join("empty")).unwrap();
    assert!(cmd(b, "one", &["status"], true).contains("A a"));
    let first = cmd(b, "one", &["commit", "-m", "first"], true);
    assert_eq!(cmd(b, "one", &["status"], true).trim(), "clean");
    cmd(b, "one", &["commit", "-m", "again"], false);
    let state = fs::read_dir(b.join("state/synced/history-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read_dir(state.join("blobs")).unwrap().count(), 1);
    std::os::unix::fs::symlink(b, root.join("unsafe")).unwrap();
    cmd(b, "one", &["commit", "-m", "bad"], false);
    assert_eq!(
        fs::read_to_string(state.join("HEAD")).unwrap().trim(),
        first.trim()
    );
    fs::remove_file(root.join("unsafe")).unwrap();
    fs::write(root.join("a"), "changed").unwrap();
    let second = cmd(b, "one", &["commit", "-m", "second"], true);
    let log = cmd(b, "one", &["log"], true);
    assert!(log.find(second.trim()).unwrap() < log.find(first.trim()).unwrap());
}

/// Show unified text hunks and byte summaries for binary changes.
#[test]
fn diff_formats() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir(&r).unwrap();
    cmd(b, "one", &["init"], true);
    fs::write(r.join("text"), "before\n").unwrap();
    fs::write(r.join("bin"), [0, 1]).unwrap();
    let a = cmd(b, "one", &["commit", "-m", "a"], true);
    fs::write(r.join("text"), "after\n").unwrap();
    fs::write(r.join("bin"), [0, 2, 3]).unwrap();
    let diff = cmd(b, "one", &["diff"], true);
    assert!(
        diff.contains("-before\n+after") && diff.contains("2 bytes") && diff.contains("3 bytes")
    );
    let c = cmd(b, "one", &["commit", "-m", "b"], true);
    assert_eq!(diff, cmd(b, "one", &["diff", a.trim(), c.trim()], true));
}

/// Restore exact bytes as a new commit without absorbing unrelated edits.
#[test]
fn safe_restore() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir(&r).unwrap();
    cmd(b, "one", &["init"], true);
    let p = r.join("bin");
    fs::write(&p, [0, 255]).unwrap();
    let a = cmd(b, "one", &["commit", "-m", "a"], true);
    fs::write(&p, [1]).unwrap();
    cmd(b, "one", &["commit", "-m", "b"], true);
    let restore = ["restore", a.trim(), "--", "bin"];
    fs::write(&p, [2]).unwrap();
    cmd(b, "one", &restore, false);
    assert_eq!(fs::read(&p).unwrap(), [2]);
    fs::write(&p, [1]).unwrap();
    fs::write(r.join("other"), "unrelated").unwrap();
    let new = cmd(b, "one", &restore, true);
    assert_ne!(new.trim(), a.trim());
    assert_eq!(fs::read(&p).unwrap(), [0, 255]);
    assert_eq!(cmd(b, "one", &["status"], true).trim(), "A other");
    cmd(b, "one", &["restore", a.trim(), "--", "../outside"], false);
}

/// A missing historical blob must never replace a working file or move HEAD.
#[test]
fn missing_blob() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir(&r).unwrap();
    cmd(b, "one", &["init"], true);
    fs::write(r.join("f"), "old").unwrap();
    let a = cmd(b, "one", &["commit", "-m", "a"], true);
    fs::write(r.join("f"), "new").unwrap();
    let c = cmd(b, "one", &["commit", "-m", "b"], true);
    let state = fs::read_dir(b.join("state/synced/history-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(
        state
            .join("blobs")
            .join(blake3::hash(b"old").to_hex().as_str()),
    )
    .unwrap();
    cmd(b, "one", &["restore", a.trim(), "--", "f"], false);
    assert_eq!(fs::read(r.join("f")).unwrap(), b"new");
    assert_eq!(fs::read_to_string(state.join("HEAD")).unwrap(), c.trim());
}

/// Reject links both in the selected root and in the restore destination.
#[test]
fn refuses_symlink_parent() {
    use std::os::unix::fs::symlink;
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir_all(r.join("dir")).unwrap();
    fs::create_dir(b.join("external")).unwrap();
    fs::write(b.join("external/f"), "untouched").unwrap();
    symlink(&r, b.join("link")).unwrap();
    cmd(b, "one", &["init", "--root", "../link"], false);
    cmd(
        b,
        "one",
        &["init", "--root", b.join("link").to_str().unwrap()],
        false,
    );
    cmd(b, "one", &["init"], true);
    fs::write(r.join("dir/f"), "old").unwrap();
    let a = cmd(b, "one", &["commit", "-m", "a"], true);
    fs::remove_dir_all(r.join("dir")).unwrap();
    cmd(b, "one", &["commit", "-m", "remove"], true);
    symlink(b.join("external"), r.join("dir")).unwrap();
    cmd(b, "one", &["restore", a.trim(), "--", "dir/f"], false);
    assert_eq!(fs::read(b.join("external/f")).unwrap(), b"untouched");
}

/// Reuse the original tree object when only edit order and timestamps differ.
#[test]
fn deterministic_tree() {
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir(&r).unwrap();
    cmd(b, "one", &["init"], true);
    fs::create_dir(r.join("empty")).unwrap();
    fs::write(r.join("f"), "hello").unwrap();
    let first = cmd(b, "one", &["commit", "-m", "first"], true);
    fs::remove_dir(r.join("empty")).unwrap();
    cmd(b, "one", &["commit", "-m", "remove empty"], true);
    fs::create_dir(r.join("empty")).unwrap();
    let last = cmd(b, "one", &["commit", "-m", "add empty"], true);
    let state = fs::read_dir(b.join("state/synced/history-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let tree = |id: &str| {
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(state.join("commits").join(id.trim())).unwrap(),
        )
        .unwrap()["tree"]
            .clone()
    };
    assert_eq!(tree(&first), tree(&last));
}

/// Encode raw Unix names with a length prefix instead of UTF-8 conversion.
#[test]
fn raw_name_tree_encoding() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let temp = tempdir().unwrap();
    let b = temp.path();
    let r = b.join("one");
    fs::create_dir(&r).unwrap();
    cmd(b, "one", &["init"], true);
    fs::write(r.join(OsStr::from_bytes(&[255])), b"x").unwrap();
    let a = cmd(b, "one", &["commit", "-m", "raw"], true);
    let state = fs::read_dir(b.join("state/synced/history-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let commit: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("commits").join(a.trim())).unwrap()).unwrap();
    let tree = fs::read(state.join("trees").join(commit["tree"].as_str().unwrap())).unwrap();
    assert_eq!(tree[..5], [0, 0, 0, 1, 255]);
    assert_eq!(cmd(b, "one", &["status"], true).trim(), "clean");
}
