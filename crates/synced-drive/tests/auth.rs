//! Exercise desktop OAuth without a browser or Google credentials.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    process::{Command, Stdio},
    thread,
};
use tiny_http::{Response, Server};
/// Simulate the user's browser redirect; verify PKCE and private refresh-token storage.
#[test]
fn login() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    let state = d.path().join("state");
    fs::create_dir(&state).unwrap();
    fs::write(state.join("oauth.json"), "production sentinel").unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", server.server_addr());
    let t = thread::spawn(move || {
        let mut req = server.recv().unwrap();
        assert_eq!(req.url(), "/token");
        let mut body = String::new();
        req.as_reader().read_to_string(&mut body).unwrap();
        assert!(body.contains("code_verifier="));
        let fixture_only = body.contains("client_id=fixture-id")
            && body.contains("client_secret=fixture-secret")
            && !body.contains("production");
        req.respond(Response::from_string(
            r#"{"access_token":"access","refresh_token":"refresh"}"#,
        ))
        .unwrap();
        assert!(fixture_only);
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_synced-drive"))
        .env("SYNCED_DRIVE_TEST_SERVER", endpoint)
        .env("SYNCED_DRIVE_CLIENT_ID", "production-id")
        .env("SYNCED_DRIVE_CLIENT_SECRET", "production-secret")
        .env("SYNCED_DRIVE_ACCESS_TOKEN", "production-token")
        .env("SYNCED_DRIVE_TEST_CLIENT_ID", "fixture-id")
        .env("SYNCED_DRIVE_TEST_CLIENT_SECRET", "fixture-secret")
        .arg("--root")
        .arg(root)
        .arg("--state-dir")
        .arg(&state)
        .arg("auth")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = reqwest::Url::parse(line.trim()).unwrap();
    let get = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .unwrap()
            .1
            .into_owned()
    };
    assert_eq!(get("code_challenge_method"), "S256");
    let cb = reqwest::Url::parse(&get("redirect_uri")).unwrap();
    let mut client = TcpStream::connect(("127.0.0.1", cb.port().unwrap())).unwrap();
    write!(
        client,
        "GET /?code=test&state={} HTTP/1.1\r\nHost: localhost\r\n\r\n",
        get("state")
    )
    .unwrap();
    assert!(child.wait().unwrap().success());
    t.join().unwrap();
    assert_eq!(get("client_id"), "fixture-id");
    assert_eq!(
        fs::read(state.join("oauth.json")).unwrap(),
        b"production sentinel"
    );
    let f = state.join("test-oauth.json");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(fs::read_to_string(f).unwrap().contains("refresh"));
}
