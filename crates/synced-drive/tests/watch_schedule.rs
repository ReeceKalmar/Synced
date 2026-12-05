//! Exercise local notifications and Drive change hints without credentials.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{fs, time::Duration};
use synced_drive::watch_schedule;
use watch_schedule::LocalWatch;
/// Treat a burst in a nested directory as one wake and ignore read-only access.
#[test]
fn coalesces_nested_writes() {
    let tree = tempfile::tempdir().unwrap();
    let sub = tree.path().join("nested");
    fs::create_dir(&sub).unwrap();
    let watch = LocalWatch::new(tree.path()).unwrap();
    for n in 0..10 {
        fs::write(sub.join("edit"), [n]).unwrap();
    }
    assert!(watch.wait(Duration::from_secs(2)).unwrap());
    fs::read(sub.join("edit")).unwrap();
    assert!(!watch.wait(Duration::ZERO).unwrap());
}

/// Follow every page before advancing and leave the cursor unchanged on partial failure.
#[test]
fn changes_cursor_is_transactional() {
    use watch_schedule::DriveHints;
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for (path, status, body) in [
            ("startPageToken?", 200, r#"{"startPageToken":"old"}"#),
            (
                "pageToken=old",
                200,
                r#"{"changes":[{}],"nextPageToken":"two"}"#,
            ),
            ("pageToken=two", 503, ""),
            (
                "pageToken=old",
                200,
                r#"{"changes":[{}],"nextPageToken":"two"}"#,
            ),
            (
                "pageToken=two",
                200,
                r#"{"changes":[],"newStartPageToken":"new"}"#,
            ),
            (
                "pageToken=new",
                200,
                r#"{"changes":[],"newStartPageToken":"new"}"#,
            ),
            (
                "pageToken=new",
                200,
                r#"{"changes":[],"nextPageToken":"new"}"#,
            ),
        ] {
            let req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert!(req.url().starts_with("/drive/v3/changes"));
            assert!(req.url().contains(path));
            req.respond(tiny_http::Response::from_string(body).with_status_code(status))
                .unwrap();
        }
    });
    let http = reqwest::blocking::Client::new();
    let get = |path: &str| http.get(format!("{url}{path}"));
    let send = |r: reqwest::blocking::RequestBuilder| Ok(r.send()?);
    let mut hints = DriveHints::default();
    assert!(hints.poll(get, send).unwrap()); // Baseline scan after obtaining the cursor.
    assert!(hints.poll(get, send).is_err());
    assert!(hints.poll(get, send).unwrap());
    assert!(!hints.poll(get, send).unwrap());
    assert!(hints.poll(get, send).is_err());
    worker.join().unwrap();
}
