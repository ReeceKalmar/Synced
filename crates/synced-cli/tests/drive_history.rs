//! Verify local history across connected, offline, and repeated Drive passes.
//! Reece Kalmar
//! Last modified: December 4 2026
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    process::Command,
    sync::{Arc, Mutex},
    thread,
};
use tiny_http::{Header, Response, Server};
/// Remote binary with mutable content and revision.
#[derive(Default)]
struct Store {
    /// Bytes uploaded or subsequently edited remotely.
    data: Option<Vec<u8>>,
    /// Number of media GETs.
    pulls: usize,
    /// Return an unavailable response.
    offline: bool,
    /// Unexpected routes, including attempts to create reserved backups.
    unexpected: Vec<String>,
    /// Number of completed hint polls and full listings.
    polls: usize,
    /// Number of full listings.
    scans: usize,
    /// Whether the next hint page should report a change.
    changed: bool,
    /// Preserved remote sibling metadata.
    copies: Vec<Value>,
    /// Number of created siblings.
    rev: u32,
}
/// Metadata and checksum calculated independently on the fake server.
fn metadata(s: &Store) -> Value {
    json!({"id":"one","parents":["root"],"trashed":false,"name":"notes.txt","mimeType":"text/plain","sha256Checksum":format!("{:x}",Sha256::digest(s.data.as_ref().unwrap()))})
}
/// Start an isolated fake Drive service and expose its state for assertions.
fn fixture() -> (String, Arc<Mutex<Store>>) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let state = Arc::new(Mutex::new(Store {
        data: Some(b"A".to_vec()),
        ..Default::default()
    }));
    let shared = state.clone();
    thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut s = shared.lock().unwrap();
            let u = req.url().to_string();
            if s.offline {
                req.respond(Response::empty(403)).unwrap();
                continue;
            }
            let mut body = Vec::new();
            req.as_reader().read_to_end(&mut body).unwrap();
            let mut etag = None;
            let reply = if u.starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#.to_string()
            } else if u.starts_with("/drive/v3/about?") {
                json!({"user":{"permissionId":"tester"}}).to_string()
            } else if u.starts_with("/drive/v3/changes/startPageToken?") {
                // A conflicted pass can invalidate the hint cursor.
                json!({"startPageToken":"baseline"}).to_string()
            } else if u.starts_with("/drive/v3/changes?") {
                s.polls += 1;
                let changes = if std::mem::take(&mut s.changed) {
                    json!([{"fileId":"one"}])
                } else {
                    json!([])
                };
                json!({"changes":changes,"newStartPageToken":"baseline"}).to_string()
            } else if u.starts_with("/drive/v3/files?") {
                s.scans += 1;
                let mut files = vec![metadata(&s)];
                files.extend(s.copies.iter().cloned());
                json!({"files":files}).to_string()
            } else if u.starts_with("/drive/v3/files/generateIds?") {
                json!({"ids":[format!("copy{}",s.rev+1)]}).to_string()
            } else if u.starts_with("/drive/v3/files/copy") {
                let id = u.split('?').next().unwrap().rsplit('/').next().unwrap();
                if let Some(copy) = s.copies.iter().find(|c| c["id"] == id) {
                    copy.to_string()
                } else {
                    req.respond(Response::empty(404)).unwrap();
                    continue;
                }
            } else if u.starts_with("/upload/drive/v3/files?") {
                let body = std::str::from_utf8(&body).unwrap();
                let parts: Vec<_> = body.split("\r\n\r\n").collect();
                let mut md: Value = serde_json::from_str(parts[1].lines().next().unwrap()).unwrap();
                let b = parts[2].lines().next().unwrap();
                s.rev += 1;
                assert_eq!(md["id"], format!("copy{}", s.rev));
                md["mimeType"] = json!("application/octet-stream");
                md["trashed"] = json!(false);
                md["sha256Checksum"] = json!(format!("{:x}", Sha256::digest(b)));
                s.copies.push(md.clone());
                md.to_string()
            } else if u == "/drive/v3/files/one?alt=media" {
                s.pulls += 1;
                String::from_utf8(s.data.clone().unwrap()).unwrap()
            } else if u.starts_with("/drive/v3/files/one?") {
                etag = Some(format!("\"v{}\"", s.rev));
                metadata(&s).to_string()
            } else {
                s.unexpected.push(u);
                req.respond(Response::empty(400)).unwrap();
                continue;
            };
            let mut res = Response::from_string(reply);
            if let Some(tag) = etag {
                res.add_header(Header::from_bytes("ETag", tag).unwrap());
            }
            req.respond(res).unwrap();
        }
    });
    (url, state)
}
/// Pull B once, disconnect, replay, upload C, then restore and upload A once.
#[test]
fn restore_uploads_once() {
    let (url, drive) = fixture();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    let file = root.join("notes.txt");
    fs::write(&file, b"A").unwrap();
    let run = |args: &[&str], success| {
        let out = Command::new(env!("CARGO_BIN_EXE_synced"))
            .current_dir(&root)
            .env("HOME", temp.path())
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("SYNCED_DRIVE_TEST_SERVER", &url)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let once = ["drive", "once"];
    run(&["drive", "once", "--dry-run"], true);
    assert!(!temp.path().join("state").exists());
    assert!(!temp.path().join(".local").exists());
    run(&once, false);
    run(&["init"], true);
    let link = root.join("unsafe");
    std::os::unix::fs::symlink(temp.path(), &link).unwrap();
    run(&once, false);
    assert!(run(&["log"], true).is_empty());
    fs::remove_file(link).unwrap();
    run(&once, true);
    let log_a = run(&["log"], true);
    let a = log_a.split_whitespace().next().unwrap();
    drive.lock().unwrap().data = Some(b"B".to_vec());
    run(&once, true);
    assert_eq!(fs::read(&file).unwrap(), b"B");
    let log_b = run(&["log"], true);
    let b = log_b.split_whitespace().next().unwrap();
    assert_eq!(log_b.lines().count(), 2);
    assert_ne!(a, b);
    assert!(!run(&["diff", a, b], true).contains(".synced-drive-"));
    drive.lock().unwrap().offline = true;
    run(&once, false);
    assert_eq!(fs::read(&file).unwrap(), b"B");
    fs::write(&file, b"B").unwrap();
    drive.lock().unwrap().offline = false;
    run(&once, true);
    assert_eq!(run(&["log"], true), log_b);
    fs::write(&file, b"C").unwrap();
    run(&once, false);
    run(&once, false);
    let log_c = run(&["log"], true);
    let c = log_c.split_whitespace().next().unwrap();
    assert_eq!(drive.lock().unwrap().data.as_deref(), Some(&b"B"[..]));
    assert_eq!(drive.lock().unwrap().rev, 1);
    let mut held = fs::OpenOptions::new().append(true).open(&file).unwrap();
    run(&["restore", a, "--", "notes.txt"], true);
    use std::{io::Write, os::unix::fs::MetadataExt};
    held.write_all(b" after restore").unwrap();
    held.sync_all().unwrap();
    let recoveries: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .as_encoded_bytes()
                .starts_with(b".synced-drive-restore-")
        })
        .collect();
    assert_eq!(
        recoveries.len(),
        1,
        "displaced open inode must remain reachable"
    );
    let recovery = &recoveries[0];
    assert_eq!(recovery.metadata().unwrap().mode() & 0o777, 0o700);
    let old = recovery.path().join("notes.txt");
    assert_eq!(
        fs::metadata(&old).unwrap().ino(),
        held.metadata().unwrap().ino()
    );
    assert_eq!(fs::read(old).unwrap(), b"C after restore");
    assert_eq!(run(&["status"], true).trim(), "clean");
    let restored = run(&["log"], true);
    assert_eq!(restored.lines().count(), 4);
    assert!(restored.contains(" restore "));
    run(&once, false);
    run(&once, false);
    assert_eq!(run(&["log"], true), restored);
    assert!(run(&["diff", b, c], true).contains("+C"));
    let d = drive.lock().unwrap();
    assert!(d.unexpected.is_empty(), "{:?}", d.unexpected);
    assert_eq!(d.data.as_deref(), Some(&b"B"[..]));
    assert_eq!((d.pulls, d.rev), (1, 2));
}
/// Terminate the real watcher on both success and assertion failure.
struct WatchChild(std::process::Child);
impl Drop for WatchChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Wait for fixture observations, with a bounded failure time.
fn until(label: &str, ready: impl Fn() -> bool) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        thread::sleep(Duration::from_millis(20));
    }
}
/// Verify idle polls, independent local wakes, remote wakes and real history checkpoints.
#[test]
fn watch_schedules_history_passes() {
    let (url, drive) = fixture();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    let file = root.join("notes.txt");
    fs::write(&file, b"A").unwrap();
    let cli = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_synced"));
        c.env("HOME", temp.path())
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("SYNCED_DRIVE_TEST_SERVER", &url)
            .arg("--root")
            .arg(&root);
        c
    };
    assert!(cli().arg("init").status().unwrap().success());
    let _watch = WatchChild(
        cli()
            .args([
                "drive",
                "--remote-folder-id",
                "root",
                "watch",
                "--interval",
                "2",
            ])
            .spawn()
            .unwrap(),
    );
    until("two idle change polls", || drive.lock().unwrap().polls >= 2);
    assert_eq!(drive.lock().unwrap().scans, 1);
    fs::write(&file, b"B").unwrap();
    until("local upload", || drive.lock().unwrap().rev == 1);
    {
        let mut s = drive.lock().unwrap();
        assert_eq!(s.polls, 2, "local edit waited for the next poll");
        // Accept B at the canonical ID; the next pass observes agreement.
        s.data = Some(b"B".to_vec());
        s.changed = true;
    }
    let ledger_dir = temp.path().join(".local/state/synced-drive");
    until("canonical B agreed", || {
        let Some(dir) = fs::read_dir(&ledger_dir)
            .ok()
            .and_then(|mut ds| ds.next())
            .and_then(Result::ok)
        else {
            return false;
        };
        fs::read(dir.path().join("ledger.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|db| {
                db["files"]["notes.txt"]["digest"] == format!("{:x}", Sha256::digest(b"B"))
            })
    });
    {
        let mut s = drive.lock().unwrap();
        s.data = Some(b"C".to_vec());
        s.changed = true;
    }
    until("remote download", || {
        fs::read(&file).is_ok_and(|b| b == b"C")
    });
    until("post-sync checkpoint", || {
        let log = cli().arg("log").output().unwrap();
        log.status.success() && String::from_utf8_lossy(&log.stdout).contains("post-sync")
    });
    let log = cli().arg("log").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).lines().count(), 3);
}
