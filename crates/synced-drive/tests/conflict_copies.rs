//! Exercise the ordinary production edit policy with an ambiguous create response.
//! Reece Kalmar
//! Last modified: December 4 2026
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    process::Command,
    sync::{Arc, Mutex},
    thread,
};
use tiny_http::{Response, Server};
#[derive(Default)]
struct Store {
    original: String,
    copies: BTreeMap<String, (String, String)>,
    ids: u32,
    posts: u32,
    unexpected: Vec<String>,
    lose: bool,
}
fn meta(id: &str, name: &str, b: &str) -> Value {
    json!({"id":id,"name":name,"parents":["root"],"trashed":false,"mimeType":"text/plain","sha256Checksum":format!("{:x}",Sha256::digest(b))})
}
#[test]
fn immutable_replay_and_races() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let s = Arc::new(Mutex::new(Store {
        original: "base".into(),
        lose: true,
        ..Store::default()
    }));
    let shared = s.clone();
    let (applied, wait_applied) = std::sync::mpsc::channel();
    let (resume, wait_resume) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut s = shared.lock().unwrap();
            let u = req.url().to_owned();
            let mut code = 200;
            let body = if u.starts_with("/drive/v3/about?") {
                json!({"user":{"permissionId":"test"}})
            } else if u.starts_with("/drive/v3/files/root?") {
                json!({"id":"root","name":"root","mimeType":"application/vnd.google-apps.folder","trashed":false})
            } else if u.starts_with("/drive/v3/files/generateIds?") {
                s.ids += 1;
                json!({"ids":[format!("copy{}",s.ids)]})
            } else if u.starts_with("/drive/v3/files?") {
                let mut files = vec![meta("original", "notes", &s.original)];
                files.extend(s.copies.iter().map(|(id, (n, b))| meta(id, n, b)));
                json!({"files":files})
            } else if u.starts_with("/drive/v3/files/original?") {
                meta("original", "notes", &s.original)
            } else if u.starts_with("/drive/v3/files/copy") {
                let id = u.split('?').next().unwrap().rsplit('/').next().unwrap();
                if let Some((n, b)) = s.copies.get(id) {
                    meta(id, n, b)
                } else {
                    code = 404;
                    Value::Null
                }
            } else if u.starts_with("/upload/drive/v3/files?") {
                let mut buf = String::new();
                req.as_reader().read_to_string(&mut buf).unwrap();
                let parts: Vec<_> = buf.split("\r\n\r\n").collect();
                let md: Value = serde_json::from_str(parts[1].lines().next().unwrap()).unwrap();
                let id = md["id"].as_str().unwrap();
                let name = md["name"].as_str().unwrap();
                let data = parts[2].lines().next().unwrap();
                assert_eq!(md["parents"], json!(["root"]));
                s.posts += 1;
                assert!(!s.copies.contains_key(id));
                s.copies.insert(id.into(), (name.into(), data.into()));
                if std::mem::take(&mut s.lose) {
                    s.original = "remote raced".into();
                    applied.send(()).unwrap();
                    wait_resume.recv().unwrap();
                    drop(req); // Client was killed after create, before its response.
                    continue;
                } else {
                    meta(id, name, data)
                }
            } else {
                s.unexpected.push(format!("{} {u}", req.method()));
                code = 400;
                Value::Null
            };
            req.respond(Response::from_string(body.to_string()).with_status_code(code))
                .unwrap();
        }
    });
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    let file = root.join("notes");
    fs::write(&file, "base").unwrap();
    let state = d.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_synced-drive"));
        command
            .env("SYNCED_DRIVE_TEST_SERVER", &url)
            .arg("--root")
            .arg(&root)
            .arg("--state-dir")
            .arg(&state)
            .arg("once");
        command
    };
    let run = || cli().output().unwrap();
    assert!(run().status.success());
    fs::write(&file, "first").unwrap();
    let preview = cli().arg("--dry-run").output().unwrap();
    assert!(!preview.status.success());
    assert_eq!(s.lock().unwrap().ids, 0);
    let mut child = cli().spawn().unwrap();
    wait_applied
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let journal: Value =
        serde_json::from_slice(&fs::read(state.join("ledger.json")).unwrap()).unwrap();
    let op = journal["conflict_copies"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(op["id"], "copy1");
    assert_eq!(op["verified"], false);
    child.kill().unwrap();
    child.wait().unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        s.lock().unwrap().copies.len(),
        1,
        "must create an immutable sibling"
    );
    for _ in 0..2 {
        let out = run();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("conflict") && err.contains("copy1"),
            "{err}"
        );
    }
    fs::write(&file, "second").unwrap();
    let out = run();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("copy2"));
    let db: Value = serde_json::from_slice(&fs::read(state.join("ledger.json")).unwrap()).unwrap();
    assert_eq!(
        db["files"]["notes"]["digest"],
        meta("original", "notes", "base")["sha256Checksum"]
    );
    {
        let s = s.lock().unwrap();
        assert!(s.unexpected.is_empty(), "{:?}", s.unexpected);
        assert_eq!((s.ids, s.posts), (2, 2));
        assert_eq!(s.original, "remote raced");
        assert_eq!(s.copies["copy1"].1, "first");
        assert_eq!(s.copies["copy2"].1, "second");
    }
    let retained = s.lock().unwrap().copies.remove("copy2").unwrap();
    let missing = run();
    assert!(
        !missing.status.success()
            && String::from_utf8_lossy(&missing.stderr).contains("refusing to recreate")
    );
    {
        let mut s = s.lock().unwrap();
        assert_eq!((s.ids, s.posts), (2, 2));
        s.copies.insert("copy2".into(), retained);
    }
    fs::write(&file, "remote raced").unwrap();
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}
