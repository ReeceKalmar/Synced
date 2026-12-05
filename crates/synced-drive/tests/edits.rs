//! Stateful Drive v3 fixture for writes, retries and divergent edits.
//! Reece Kalmar
//! Last modified: December 4 2026
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    process::{Command, Output},
    sync::{Arc, Mutex},
    thread,
};
use tiny_http::{Response, Server};
/// Remote binary with mutable content and revision.
#[derive(Default)]
struct Store {
    /// Bytes uploaded or subsequently edited remotely.
    data: Option<Vec<u8>>,
    /// Number of generated IDs requested.
    reserved: u32,
    /// Fail the first create before applying it.
    fail: bool,
    /// Current revision, used in HTTP preconditions.
    rev: u32,
}
/// Metadata and checksum calculated independently on the fake server.
fn metadata(s: &Store) -> Value {
    json!({"id":"one","parents":[if s.rev==777{"moved"}else{"root"}],"trashed":false,"name":"notes","mimeType":"text/plain","sha256Checksum":format!("{:x}",Sha256::digest(s.data.as_ref().unwrap()))})
}
/// Start an isolated fake Drive service and expose its state for assertions.
fn fixture() -> (String, Arc<Mutex<Store>>) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let state = Arc::new(Mutex::new(Store {
        fail: true,
        ..Default::default()
    }));
    let shared = state.clone();
    thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut s = shared.lock().unwrap();
            let u = req.url().to_string();
            let mut code = 200;
            let mut body = Vec::new();
            req.as_reader().read_to_end(&mut body).unwrap();
            let reply = if u.starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#.to_string()
            } else if u.starts_with("/drive/v3/about?") {
                json!({"user":{"permissionId":if s.rev==999{"other"}else{"tester"}}}).to_string()
            } else if u.starts_with("/drive/v3/files/generateIds?") {
                s.reserved += 1;
                json!({"ids":["one"]}).to_string()
            } else if u.starts_with("/drive/v3/files?") {
                json!({"files":s.data.as_ref().map(|_|vec![metadata(&s)]).unwrap_or_default()})
                    .to_string()
            } else if u.starts_with("/upload/drive/v3/files?") {
                assert!(String::from_utf8_lossy(&body).contains("\"id\":\"one\""));
                if s.fail {
                    s.fail = false;
                    code = 503;
                    String::new()
                } else {
                    assert!(String::from_utf8_lossy(&body).contains("new contents"));
                    s.data = Some(b"new contents".to_vec());
                    metadata(&s).to_string()
                }
            } else if u == "/drive/v3/files/one?alt=media" {
                String::from_utf8(s.data.clone().unwrap()).unwrap()
            } else if u.starts_with("/drive/v3/files/one?") {
                metadata(&s).to_string()
            } else {
                panic!("unexpected {u}")
            };
            let res = Response::from_string(reply).with_status_code(code);
            req.respond(res).unwrap();
        }
    });
    (url, state)
}
/// Restart after a failed create, reuse its reserved ID, then propagate unilateral edits.
#[test]
fn durable_create_and_edits() {
    let (url, remote) = fixture();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("local");
    let state = temp.path().join("state");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("notes");
    fs::write(&path, "new contents").unwrap();
    let run = || -> Output {
        Command::new(env!("CARGO_BIN_EXE_synced-drive"))
            .env("SYNCED_DRIVE_TEST_SERVER", &url)
            .arg("--root")
            .arg(&dir)
            .arg("--state-dir")
            .arg(&state)
            .arg("once")
            .output()
            .unwrap()
    };
    let good = || {
        let o = run();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };
    assert!(!run().status.success());
    let db: Value = serde_json::from_slice(&fs::read(state.join("ledger.json")).unwrap()).unwrap();
    assert_eq!(db["pending"]["notes"], "one");
    good();
    assert_eq!(remote.lock().unwrap().reserved, 1);
    remote.lock().unwrap().rev = 999;
    assert!(!run().status.success());
    remote.lock().unwrap().rev = 1;
    fs::write(&path, "local edit").unwrap();
    remote.lock().unwrap().rev = 777;
    assert!(!run().status.success());
    assert_eq!(
        remote.lock().unwrap().data.as_deref(),
        Some(&b"new contents"[..])
    );
    remote.lock().unwrap().rev = 1;
    // Restore the baseline locally, then exercise a remote-only download.
    fs::write(&path, "new contents").unwrap();
    remote.lock().unwrap().data = Some(b"remote edit".to_vec());
    good();
    assert_eq!(fs::read(&path).unwrap(), b"remote edit");
    fs::remove_file(&path).unwrap();
    assert!(!run().status.success());
    assert!(!path.exists());
}
