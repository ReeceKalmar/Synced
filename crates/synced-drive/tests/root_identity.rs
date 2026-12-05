//! Verify root binding and independent sibling reconciliation.
//! Reece Kalmar
//! Last modified: December 4 2026
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::PathBuf,
    process::{Command, Output},
    thread,
};
use tiny_http::{Response, Server};
struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    host: String,
}
impl Fixture {
    fn new(with_folder: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let state = dir.path().join("state");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&state).unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let host = format!("http://{}", server.server_addr());
        thread::spawn(move || {
            for req in server.incoming_requests() {
                let body = if req.url().contains("/about?") {
                    json!({"user":{"permissionId":"fixture"}})
                } else if req.url().contains("/root?") {
                    json!({"id":"root","name":"root","mimeType":"application/vnd.google-apps.folder","trashed":false})
                } else if with_folder && req.url().contains("%27root%27") {
                    json!({"files":[{"id":"folder","name":"good","mimeType":"application/vnd.google-apps.folder"}]})
                } else {
                    json!({"files":[]})
                };
                req.respond(Response::from_string(body.to_string()))
                    .unwrap();
            }
        });
        Self {
            _dir: dir,
            root,
            state,
            host,
        }
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_synced-drive"));
        cmd.env("SYNCED_DRIVE_TEST_SERVER", &self.host)
            .arg("--root")
            .arg(&self.root)
            .arg("--state-dir")
            .arg(&self.state);
        cmd
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    fn ledger(&self) -> PathBuf {
        self.state.join("ledger.json")
    }
}
#[test]
fn empty_root_is_bound_and_replacement_is_rejected() {
    let f = Fixture::new(false);
    assert!(f.run(&["once"]).status.success());
    let original = fs::read(f.ledger()).unwrap();
    let db: Value = serde_json::from_slice(&original).unwrap();
    let meta = f.root.metadata().unwrap();
    assert_eq!(db["root_dev"], meta.dev());
    assert_eq!(db["root_ino"], meta.ino());
    fs::rename(&f.root, f.root.with_extension("old")).unwrap();
    fs::create_dir(&f.root).unwrap();
    let out = f.run(&["once"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("root identity"));
    assert_eq!(fs::read(f.ledger()).unwrap(), original);
}
#[test]
fn watch_rechecks_root_identity_between_passes() {
    use std::time::{Duration, Instant};
    let f = Fixture::new(true);
    let log = f.state.join("watch-errors");
    let mut child = f
        .command()
        .args(["watch", "--interval", "1"])
        .stderr(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(6);
    let wait = |check: &dyn Fn() -> bool| {
        while !check() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
        check()
    };
    let ready = wait(&|| f.root.join("good").is_dir());
    fs::rename(&f.root, f.root.with_extension("old")).unwrap();
    fs::create_dir(&f.root).unwrap();
    let refused = wait(&|| fs::read_to_string(&log).unwrap().contains("root identity"));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ready && refused);
    assert!(!f.root.join("good").exists());
}
#[test]
fn legacy_ledger_is_not_adopted() {
    let f = Fixture::new(false);
    let old = json!({"root":f.root,"remote":format!("{}/root",f.host),"files":{},"pending":{}})
        .to_string();
    fs::write(f.ledger(), &old).unwrap();
    let out = f.run(&["once"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("root identity"));
    assert_eq!(fs::read_to_string(f.ledger()).unwrap(), old);
}
#[test]
fn invalid_name_does_not_block_valid_sibling() {
    let f = Fixture::new(true);
    fs::write(f.root.join(OsStr::from_bytes(b"bad\xff")), "untouched").unwrap();
    let out = f.run(&["once"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("non-UTF8"));
    assert!(f.root.join("good").is_dir());
    assert!(out.status.success());
    let db: Value = serde_json::from_slice(&fs::read(f.ledger()).unwrap()).unwrap();
    assert_eq!(db["files"].as_object().unwrap().len(), 1);
}
