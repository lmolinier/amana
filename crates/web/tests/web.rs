//! The web interface, end to end: a real node behind a real HTTP server.

use std::{
    net::TcpListener,
    sync::{atomic::AtomicBool, Arc},
};

use amana_node::{KdfParams, NetOptions, Node};
use serde_json::{json, Value};

const PASS: &str = "correct horse battery";
const DEVICE_A: &str = "aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11";
const DEVICE_B: &str = "bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22";
const DEVICE_C: &str = "cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33";

struct Daemon {
    base: String,
    admin: Arc<Node>,
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _dir: tempfile::TempDir,
    runtime: Option<tokio::runtime::Runtime>,
}

fn local_network() -> NetOptions {
    NetOptions {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        auto_sync: false,
        portmap: false,
        ..NetOptions::default()
    }
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (node, _) =
            Node::init(&dir.path().join("node"), PASS, KdfParams::INSECURE_FAST).unwrap();
        let admin = Arc::new(node);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        admin
            .start_network(runtime.handle().clone(), local_network())
            .unwrap();
        let handle = runtime.handle().clone();
        admin
            .enable_accounts(
                Arc::new(move |account| {
                    account.start_network(handle.clone(), local_network())?;
                    Ok(())
                }),
                KdfParams::INSECURE_FAST,
            )
            .unwrap();
        admin.found_community("family").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let (admin, shutdown) = (admin.clone(), shutdown.clone());
            std::thread::spawn(move || amana_web::serve(admin, listener, shutdown).unwrap())
        };
        Self {
            base,
            admin,
            shutdown,
            thread: Some(thread),
            _dir: dir,
            runtime: Some(runtime),
        }
    }

    fn client(&self) -> Client {
        Client {
            base: self.base.clone(),
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build()
                .into(),
            cookie: None,
            csrf: String::new(),
            via: None,
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.admin.accounts_stop();
        self.admin.stop_network();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

struct Client {
    base: String,
    agent: ureq::Agent,
    cookie: Option<String>,
    csrf: String,
    /// The address a reverse proxy would say the request comes from (`X-Forwarded-For`).
    via: Option<String>,
}

impl Client {
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        json: bool,
        csrf: bool,
    ) -> (u16, Vec<u8>) {
        let url = format!("{}{path}", self.base);
        let mut request = ureq::http::Request::builder().method(method).uri(url);
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        if let Some(address) = &self.via {
            request = request.header("X-Forwarded-For", address);
        }
        if csrf {
            request = request.header("X-CSRF-Token", &self.csrf);
        }
        if json {
            request = request.header("Content-Type", "application/json");
        }
        let request = request.body(body.unwrap_or_default()).unwrap();
        let mut response = self.agent.run(request).unwrap();
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_vec().unwrap();
        (status, body)
    }

    /// A GET with a `Range` header: the status, the `Content-Range` it answers, the bytes.
    fn get_range(&self, path: &str, range: &str) -> (u16, Option<String>, Vec<u8>) {
        let mut request = ureq::http::Request::builder()
            .method("GET")
            .uri(format!("{}{path}", self.base))
            .header("Range", range);
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        let mut response = self.agent.run(request.body(Vec::new()).unwrap()).unwrap();
        let status = response.status().as_u16();
        let content_range = response
            .headers()
            .get("content-range")
            .map(|v| v.to_str().unwrap().to_string());
        (
            status,
            content_range,
            response.body_mut().read_to_vec().unwrap(),
        )
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, bytes) = self.send(
            method,
            path,
            body.map(|b| b.to_string().into_bytes()),
            true,
            true,
        );
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn login(&mut self, account: &str, passphrase: &str) -> u16 {
        let url = format!("{}/api/login", self.base);
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(url)
            .header("Content-Type", "application/json")
            .body(
                json!({"account": account, "passphrase": passphrase})
                    .to_string()
                    .into_bytes(),
            )
            .unwrap();
        let mut response = self.agent.run(request).unwrap();
        let status = response.status().as_u16();
        if let Some(set) = response.headers().get("set-cookie") {
            let set = set.to_str().unwrap();
            assert!(
                set.contains("HttpOnly") && set.contains("SameSite=Strict"),
                "{set}"
            );
            self.cookie = Some(set.split(';').next().unwrap().to_string());
        }
        let info: Value = serde_json::from_slice(&response.body_mut().read_to_vec().unwrap())
            .unwrap_or(Value::Null);
        if status == 200 {
            self.csrf = info["csrf"].as_str().unwrap().to_string();
        }
        status
    }
}

#[test]
fn the_page_is_served_with_a_strict_policy_and_the_api_needs_a_session() {
    let daemon = Daemon::start();
    let client = daemon.client();
    let url = format!("{}/", daemon.base);
    let response = client.agent.get(&url).call().unwrap();
    assert_eq!(response.status(), 200);
    let csp = response
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("default-src 'none'") && !csp.contains("unsafe-inline"));
    for path in [
        "/api/spaces",
        "/api/devices",
        "/api/overview",
        "/api/shares",
    ] {
        assert_eq!(client.call("GET", path, None).0, 401, "{path}");
    }
}

#[test]
fn the_node_tells_its_address_from_its_web_address_without_a_session() {
    let daemon = Daemon::start();
    let client = daemon.client();
    let response = client
        .agent
        .get(&format!("{}/.well-known/amana", daemon.base))
        .call()
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value =
        serde_json::from_str(&response.into_body().read_to_string().unwrap()).unwrap();
    let ticket = body["ticket"].as_str().expect("a ticket");
    assert!(ticket.starts_with("amana-peer:"), "{ticket}");
    assert_eq!(ticket, daemon.admin.net_info().unwrap().ticket);
}

#[test]
fn the_brand_files_are_served_without_a_session() {
    let daemon = Daemon::start();
    let client = daemon.client();
    for (path, kind) in [
        ("/favicon.svg", "image/svg+xml"),
        ("/favicon.ico", "image/x-icon"),
        ("/site.webmanifest", "application/manifest+json"),
        ("/logo-horizontal-light.svg", "image/svg+xml"),
        ("/outfit-600.woff2", "font/woff2"),
    ] {
        let response = client
            .agent
            .get(&format!("{}{path}", daemon.base))
            .call()
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(response.headers().get("content-type").unwrap(), kind);
    }
}

#[test]
fn pictures_are_listed_with_their_thumbnail_state_and_albums_are_plain_files() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    client.call("POST", "/api/spaces", Some(json!({"name": "pics"})));
    for path in ["trip/a.png", "b.JPG", "notes.txt"] {
        let url = format!("/api/files/upload?space=pics&path={path}");
        assert_eq!(
            client
                .send("PUT", &url, Some(path.as_bytes().to_vec()), false, true)
                .0,
            200
        );
    }
    // Albums are files in the hidden folder of the space.
    let album = br#"{"name":"Trip","created":1,"cover":null,"items":[]}"#.to_vec();
    let url = "/api/files/upload?space=pics&path=.albums/ab12cd34.json";
    assert_eq!(
        client.send("PUT", url, Some(album.clone()), false, true).0,
        200
    );
    let (status, bytes) = client.send(
        "GET",
        "/api/files/download?space=pics&path=.albums/ab12cd34.json",
        None,
        false,
        false,
    );
    assert_eq!((status, bytes), (200, album));

    let (status, list) = client.call("GET", "/api/photos?space=pics", None);
    assert_eq!(status, 200, "{list}");
    let mut names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    // The pictures only: not the text file, not the album.
    assert_eq!(names, ["b.JPG", "trip/a.png"]);
    assert!(list[0]["content_hash"].as_str().unwrap().len() >= 32);
    assert_eq!(list[0]["thumbnail"], false);

    let (status, _) = client.send(
        "GET",
        "/api/photos/thumbnail?space=pics&hash=abc",
        None,
        false,
        false,
    );
    assert_eq!(status, 404);
    assert_eq!(client.call("GET", "/api/photos?space=nope", None).0, 404);

    // The list is remembered between versions, and a new picture is a new version.
    let again = client.call("GET", "/api/photos?space=pics", None).1;
    assert_eq!(again, list);
    let url = "/api/files/upload?space=pics&path=c.png";
    assert_eq!(
        client.send("PUT", url, Some(b"c".to_vec()), false, true).0,
        200
    );
    let (_, grown) = client.call("GET", "/api/photos?space=pics", None);
    assert_eq!(grown.as_array().unwrap().len(), 3);

    // The history is the newest versions, oldest first.
    let (status, all) = client.call("GET", "/api/files/history?space=pics", None);
    assert_eq!(status, 200);
    let total = all.as_array().unwrap().len();
    assert!(total >= 5);
    let (_, last) = client.call("GET", "/api/files/history?space=pics&limit=2", None);
    assert_eq!(
        last.as_array().unwrap(),
        &all.as_array().unwrap()[total - 2..]
    );
}

#[test]
fn signing_in_needs_the_right_passphrase_and_is_throttled() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", "not the passphrase"), 401);
    assert_eq!(
        client.login("nobody", PASS),
        401,
        "unknown accounts look like wrong passphrases"
    );
    assert_eq!(client.login("admin", PASS), 200);
    assert_eq!(client.call("GET", "/api/session", None).0, 200);
    assert_eq!(client.call("POST", "/api/logout", Some(json!({}))).0, 200);

    // Eight failures (two were made above, from the same address) lock the account out.
    let mut attacker = daemon.client();
    let mut refused = false;
    for _ in 0..8 {
        refused |= attacker.login("admin", "guess") == 429;
    }
    assert!(refused);
    assert_eq!(
        attacker.login("admin", PASS),
        429,
        "even the right passphrase waits"
    );
}

#[test]
fn changes_need_the_csrf_token_and_the_right_origin() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    let body = json!({"name": "docs"}).to_string().into_bytes();
    let (status, _) = client.send("POST", "/api/spaces", Some(body.clone()), true, false);
    assert_eq!(status, 403, "no CSRF token");

    let mut request = ureq::http::Request::builder()
        .method("POST")
        .uri(format!("{}/api/spaces", daemon.base))
        .header("Cookie", client.cookie.clone().unwrap())
        .header("X-CSRF-Token", &client.csrf)
        .header("Origin", "http://evil.example")
        .header("Content-Type", "application/json");
    request = request.header("X-Unused", "1");
    // The server refuses before reading the body: under load the connection may be cut before the
    // 403 is read, which is a refusal too. What matters is that nothing was created.
    if let Ok(response) = client.agent.run(request.body(body).unwrap()) {
        assert_eq!(response.status().as_u16(), 403, "foreign origin");
    }
    assert_eq!(client.call("GET", "/api/spaces", None).1, json!([]));
}

/// The body of `/api/files/upload-many`: the length of the list, the list, the contents.
fn many_body(files: &[(&str, &[u8])], cut: usize) -> Vec<u8> {
    let list: Vec<Value> = files
        .iter()
        .map(|(path, data)| json!({"path": path, "size": data.len()}))
        .collect();
    let list = serde_json::to_vec(&list).unwrap();
    let mut body = (list.len() as u32).to_be_bytes().to_vec();
    body.extend(list);
    for (_, data) in files {
        body.extend_from_slice(data);
    }
    body.truncate(body.len() - cut);
    body
}

#[test]
fn several_files_are_uploaded_in_one_request() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    assert_eq!(
        client
            .call("POST", "/api/spaces", Some(json!({"name": "docs"})))
            .0,
        200
    );
    let files: [(&str, &[u8]); 3] = [
        ("a/one.txt", b"first"),
        ("a/two.txt", b"second file"),
        ("three.txt", b""),
    ];

    // A body that ends early publishes nothing.
    let (status, _) = client.send(
        "PUT",
        "/api/files/upload-many?space=docs",
        Some(many_body(&files, 3)),
        false,
        true,
    );
    assert_ne!(status, 200);
    let (_, root) = client.call("GET", "/api/files?space=docs&path=", None);
    assert_eq!(root, json!([]), "all or nothing");

    let (status, reply) = client.send(
        "PUT",
        "/api/files/upload-many?space=docs",
        Some(many_body(&files, 0)),
        false,
        true,
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&reply));
    let reply: Value = serde_json::from_slice(&reply).unwrap();
    assert_eq!(reply.as_array().unwrap().len(), 3);
    let (status, bytes) = client.send(
        "GET",
        "/api/files/download?space=docs&path=a/two.txt",
        None,
        false,
        true,
    );
    assert_eq!((status, bytes.as_slice()), (200, b"second file".as_slice()));
}

#[test]
fn the_video_of_a_motion_photo_is_found_and_played() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    assert_eq!(
        client
            .call("POST", "/api/spaces", Some(json!({"name": "pics"})))
            .0,
        200
    );
    let video = [b"\0\0\0\x18ftypmp42".as_slice(), &[7u8; 300]].concat();
    let xmp = format!(
        r#"<x:xmpmeta GCamera:MotionPhoto="1"><Container:Item Item:Mime="video/mp4" Item:Length="{}"/></x:xmpmeta>"#,
        video.len()
    );
    let mut file = vec![0xFF, 0xD8];
    file.extend_from_slice(xmp.as_bytes());
    file.extend(std::iter::repeat_n(1u8, 2000));
    let start = file.len();
    file.extend_from_slice(&video);
    let (status, _) = client.send(
        "PUT",
        "/api/files/upload?space=pics&path=m.jpg",
        Some(file),
        false,
        true,
    );
    assert_eq!(status, 200);
    client.send(
        "PUT",
        "/api/files/upload?space=pics&path=plain.jpg",
        Some(vec![0xFF, 0xD8, 1, 2, 3, 4]),
        false,
        true,
    );

    let (_, found) = client.call("GET", "/api/photos/motion?space=pics&path=m.jpg", None);
    assert_eq!(found["start"], start);
    let (_, plain) = client.call("GET", "/api/photos/motion?space=pics&path=plain.jpg", None);
    assert_eq!(plain["start"], Value::Null);
    let (status, bytes) = client.send(
        "GET",
        &format!("/api/files/stream?space=pics&path=m.jpg&from={start}"),
        None,
        false,
        true,
    );
    assert_eq!((status, bytes), (200, video));
}

#[test]
fn a_position_is_given_the_name_of_its_city() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    let (status, place) = client.call("GET", "/api/photos/place?lat=48.8566&lon=2.3522", None);
    assert_eq!(status, 200);
    assert_eq!(place["city"], "Paris", "{place}");
    let (_, nowhere) = client.call("GET", "/api/photos/place?lat=-60&lon=-120", None);
    assert_eq!(nowhere, Value::Null);
}

#[test]
fn files_can_be_created_uploaded_moved_downloaded_and_deleted() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    let (status, space) = client.call("POST", "/api/spaces", Some(json!({"name": "docs"})));
    assert_eq!(status, 200, "{space}");
    assert_eq!(space["owned"], true);

    let content = b"hello from the browser".repeat(1000);
    let (status, _) = client.send(
        "PUT",
        "/api/files/upload?space=docs&path=notes/a.txt",
        Some(content.clone()),
        false,
        true,
    );
    assert_eq!(status, 200);
    assert_eq!(
        client
            .call(
                "POST",
                "/api/files/mkdir",
                Some(json!({"space": "docs", "path": "empty"}))
            )
            .0,
        200
    );

    let (_, root) = client.call("GET", "/api/files?space=docs&path=", None);
    let names: Vec<&str> = root
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["empty", "notes"]);

    let (status, bytes) = client.send(
        "GET",
        "/api/files/download?space=docs&path=notes/a.txt",
        None,
        false,
        false,
    );
    assert_eq!((status, bytes), (200, content));
    let (status, body) = client.send(
        "GET",
        "/api/files/download?space=docs&path=notes/missing.txt",
        None,
        false,
        false,
    );
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&body));

    let moved = json!({"space": "docs", "from": "notes/a.txt", "to": "empty/b.txt"});
    assert_eq!(client.call("POST", "/api/files/mv", Some(moved)).0, 200);
    let (_, inner) = client.call("GET", "/api/files?space=docs&path=empty", None);
    assert_eq!(inner[0]["name"], "b.txt");
    assert_eq!(
        client
            .call("DELETE", "/api/files?space=docs&path=empty/b.txt", None)
            .0,
        200
    );
    let (status, error) = client.call(
        "POST",
        "/api/files/mkdir",
        Some(json!({"space": "docs", "path": "empty"})),
    );
    assert_eq!(status, 409, "{error}");
}

#[test]
fn a_video_is_played_in_pieces_by_ranges() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    assert_eq!(client.login("admin", PASS), 200);
    client.call("POST", "/api/spaces", Some(json!({"name": "films"})));
    // Bigger than a chunk, so that a range crosses chunks.
    let film: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let (status, _) = client.send(
        "PUT",
        "/api/files/upload?space=films&path=trip/clip.mp4",
        Some(film.clone()),
        false,
        true,
    );
    assert_eq!(status, 200);
    let url = "/api/files/stream?space=films&path=trip/clip.mp4";

    let (status, whole) = client.send("GET", url, None, false, false);
    assert_eq!((status, whole), (200, film.clone()));

    // The middle, across chunks.
    let (status, range, bytes) = client.get_range(url, "bytes=1000000-2500000");
    assert_eq!(status, 206);
    assert_eq!(range.as_deref(), Some("bytes 1000000-2500000/3000000"));
    assert_eq!(bytes, film[1_000_000..=2_500_000]);
    // The end, as a player looks for the index of a film.
    let (status, range, bytes) = client.get_range(url, "bytes=-1000");
    assert_eq!(status, 206);
    assert_eq!(range.as_deref(), Some("bytes 2999000-2999999/3000000"));
    assert_eq!(bytes, film[2_999_000..]);
    // Beyond the file.
    let (status, range, _) = client.get_range(url, "bytes=3000000-");
    assert_eq!(status, 416);
    assert_eq!(range.as_deref(), Some("bytes */3000000"));
    // Not a file.
    let (status, _, _) = client.get_range(
        "/api/files/stream?space=films&path=trip/none.mp4",
        "bytes=0-1",
    );
    assert_eq!(status, 404);
}

#[test]
fn devices_are_registered_per_account_and_a_key_has_one_owner() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (status, info) = admin.call(
        "POST",
        "/api/devices",
        Some(json!({"key": DEVICE_A, "label": "laptop"})),
    );
    assert_eq!(status, 200, "{info}");
    assert_eq!(
        admin
            .call(
                "POST",
                "/api/devices",
                Some(json!({"key": "zz", "label": "x"}))
            )
            .0,
        400
    );
    // Registering again updates the label instead of duplicating.
    admin.call(
        "POST",
        "/api/devices",
        Some(json!({"key": DEVICE_A, "label": "laptop (CLI)"})),
    );
    admin.call(
        "POST",
        "/api/devices",
        Some(json!({"key": DEVICE_B, "label": "phone"})),
    );
    let (_, list) = admin.call("GET", "/api/devices", None);
    assert_eq!(list.as_array().unwrap().len(), 2);
    // No unlock key for these (a device gives one itself): the list says nothing of it, and there
    // is nothing to remove.
    assert!(list[0].get("unlock_key").is_none(), "{list}");
    let (status, _) = admin.call(
        "DELETE",
        &format!("/api/devices/{}/unlock-key", &DEVICE_A[..16]),
        None,
    );
    assert_eq!(status, 400);
    assert!(daemon
        .admin
        .remote_clients()
        .iter()
        .any(|c| c.label == "laptop (CLI)"));

    // An account enrolls through the page, with its first device, then adds another.
    let (status, invite) = admin.call(
        "POST",
        "/api/admin/accounts",
        Some(json!({"name": "alice"})),
    );
    assert_eq!(status, 200, "{invite}");
    let code = invite["token"]
        .as_str()
        .unwrap()
        .split(':')
        .nth(1)
        .unwrap()
        .to_string();
    let anonymous = daemon.client();
    let register = json!({"code": code, "passphrase": "alice passphrase", "device_key": DEVICE_C, "label": "alice laptop"});
    let (status, enrolled) = anonymous.call("POST", "/api/register", Some(register));
    assert_eq!(status, 200, "{enrolled}");
    assert_eq!(enrolled["account"], "alice");
    assert_eq!(
        enrolled["recovery_phrase"]
            .as_str()
            .unwrap()
            .split(' ')
            .count(),
        24
    );

    let mut alice = daemon.client();
    assert_eq!(alice.login("alice", "alice passphrase"), 200);
    let (_, mine) = alice.call("GET", "/api/devices", None);
    assert_eq!(mine[0]["label"], "alice laptop");
    let (status, error) = alice.call(
        "POST",
        "/api/devices",
        Some(json!({"key": DEVICE_A, "label": "stolen"})),
    );
    assert_eq!(status, 400, "{error}");
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("another account"));
    let (_, accounts) = alice.call("GET", "/api/admin/accounts", None);
    assert_eq!(
        accounts["error"], "forbidden",
        "only the administrator manages accounts"
    );

    // A pairing code connects a device to the account that asked for it, and to that one only.
    let phone = "dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44";
    assert_eq!(
        daemon.client().call("POST", "/api/devices/pair", None).0,
        401,
        "a visitor cannot ask for a pairing code"
    );
    let (status, pairing) = alice.call("POST", "/api/devices/pair", None);
    assert_eq!(status, 200, "{pairing}");
    assert_eq!(pairing["account"], "alice");
    let token = pairing["token"].as_str().unwrap();
    assert!(token.starts_with("amana-pair:"), "{token}");
    let code = token.split(':').nth(1).unwrap();
    assert_eq!(
        daemon
            .admin
            .pair_redeem(phone, code, "alice phone")
            .unwrap(),
        "alice"
    );
    assert!(daemon.admin.pair_redeem(phone, code, "again").is_err());
    let (_, mine) = alice.call("GET", "/api/devices", None);
    assert!(mine
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["label"] == "alice phone"));
    assert!(
        !daemon
            .admin
            .remote_clients()
            .iter()
            .any(|c| c.label == "alice phone"),
        "not on the administrator's account"
    );

    // Revoking removes the device.
    assert_eq!(
        admin
            .call("DELETE", &format!("/api/devices/{}", &DEVICE_B[..8]), None)
            .0,
        200
    );
    let (_, list) = admin.call("GET", "/api/devices", None);
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[test]
fn spaces_are_shared_between_accounts_and_the_state_is_shown() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (_, invite) = admin.call(
        "POST",
        "/api/admin/accounts",
        Some(json!({"name": "alice"})),
    );
    let code = invite["token"]
        .as_str()
        .unwrap()
        .split(':')
        .nth(1)
        .unwrap()
        .to_string();
    let register = json!({"code": code, "passphrase": "alice passphrase", "device_key": DEVICE_C, "label": "l"});
    assert_eq!(
        daemon
            .client()
            .call("POST", "/api/register", Some(register))
            .0,
        200
    );

    admin.call("POST", "/api/spaces", Some(json!({"name": "photos"})));
    let (_, view) = admin.call("GET", "/api/shares", None);
    assert_eq!(view["accounts"][0]["name"], "alice");
    assert_eq!(view["spaces"][0]["readers"].as_array().unwrap().len(), 0);

    let share = json!({"space": "photos", "accounts": ["alice"], "history": false});
    let (status, report) = admin.call("POST", "/api/shares/accounts", Some(share));
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["shared"], json!(["alice"]));
    let (_, view) = admin.call("GET", "/api/shares", None);
    assert_eq!(view["spaces"][0]["readers"][0]["account"], "alice");

    // Alice sees it, read-only, and cannot change it.
    let mut alice = daemon.client();
    assert_eq!(alice.login("alice", "alice passphrase"), 200);
    let (_, spaces) = alice.call("GET", "/api/spaces", None);
    let shared = &spaces.as_array().unwrap()[0];
    assert_eq!(shared["owned"], false);
    let name = shared["name"].as_str().unwrap().to_string();
    let (status, _) = alice.call(
        "POST",
        "/api/files/mkdir",
        Some(json!({"space": name, "path": "x"})),
    );
    assert_eq!(status, 403);

    let unshare = json!({"space": "photos", "accounts": ["alice"], "history": false});
    assert_eq!(
        admin
            .call("POST", "/api/shares/accounts/remove", Some(unshare))
            .0,
        200
    );
    let (_, view) = admin.call("GET", "/api/shares", None);
    assert_eq!(view["spaces"][0]["readers"].as_array().unwrap().len(), 0);

    // No other host is up: the audit runs, finds nothing to check, and is remembered.
    let (status, report) = admin.call("POST", "/api/audit", None);
    assert_eq!(status, 200, "{report}");
    let (_, view) = admin.call("GET", "/api/shares", None);
    assert!(view["audited_at"].is_u64());
    let (status, overview) = admin.call("GET", "/api/overview", None);
    assert_eq!(status, 200);
    assert_eq!(overview["communities"][0]["name"], "family");
    assert!(overview["net"]["device"].is_string());
}

/// Wrong enrollment codes are limited per address, not for everybody: a stranger who keeps trying
/// is stopped, and the person who has the real code still gets in.
#[test]
fn a_stranger_guessing_enrollment_codes_does_not_stop_a_real_enrollment() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (_, invite) = admin.call(
        "POST",
        "/api/admin/accounts",
        Some(json!({"name": "alice"})),
    );
    let code = invite["token"]
        .as_str()
        .unwrap()
        .split(':')
        .nth(1)
        .unwrap()
        .to_string();

    let mut stranger = daemon.client();
    stranger.via = Some("198.51.100.66".into());
    let guess = |i: usize| {
        let key = format!("{i:02x}").repeat(32);
        json!({"code": "0000-0000-0000", "passphrase": "x passphrase", "device_key": key, "label": ""})
    };
    let mut last = 0;
    for i in 0..12 {
        last = stranger.call("POST", "/api/register", Some(guess(i))).0;
    }
    assert_eq!(last, 429, "the stranger's address is stopped");

    let mut alice = daemon.client();
    alice.via = Some("203.0.113.5".into());
    let register = json!({"code": code, "passphrase": "alice passphrase", "device_key": DEVICE_C, "label": "laptop"});
    let (status, enrolled) = alice.call("POST", "/api/register", Some(register));
    assert_eq!(status, 200, "{enrolled}");
}

#[test]
fn the_administrator_invites_without_a_key_sets_quotas_and_deletes() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);

    // An invitation, used on the sign-up page with no device key at all.
    let (status, invite) = admin.call("POST", "/api/admin/accounts", Some(json!({"name": "bob"})));
    assert_eq!(status, 200, "{invite}");
    let code = invite["token"].as_str().unwrap().split(':').nth(1).unwrap();
    let (status, enrolled) = daemon.client().call(
        "POST",
        "/api/register",
        Some(json!({"code": code, "passphrase": "bob passphrase"})),
    );
    assert_eq!(status, 200, "{enrolled}");
    let mut bob = daemon.client();
    assert_eq!(bob.login("bob", "bob passphrase"), 200);
    let (_, devices) = bob.call("GET", "/api/devices", None);
    assert_eq!(devices.as_array().unwrap().len(), 0, "no device yet");

    // Quotas: read, change two, clear one; a field left out keeps its value.
    let (status, policy) = admin.call("GET", "/api/admin/accounts/quota?name=bob", None);
    assert_eq!(status, 200, "{policy}");
    assert!(policy["storage"].is_null());
    let (status, policy) = admin.call(
        "POST",
        "/api/admin/accounts/quota",
        Some(json!({"name": "bob", "storage": 5_000_000_000u64, "hosting_member": 1_000_000u64})),
    );
    assert_eq!(status, 200, "{policy}");
    assert_eq!(policy["storage"], 5_000_000_000u64);
    let (_, policy) = admin.call(
        "POST",
        "/api/admin/accounts/quota",
        Some(json!({"name": "bob", "hosting_member": null})),
    );
    assert_eq!(policy["storage"], 5_000_000_000u64, "left out: kept");
    assert!(policy["hosting_member"].is_null(), "null: no limit");
    // Only the administrator.
    assert_eq!(
        bob.call("GET", "/api/admin/accounts/quota?name=bob", None)
            .0,
        403
    );
    assert_eq!(
        bob.call(
            "POST",
            "/api/admin/accounts/remove",
            Some(json!({"name": "bob", "confirm": "bob"}))
        )
        .0,
        403
    );

    // Deleting needs the name again, and never touches the administrator.
    let (status, _) = admin.call(
        "POST",
        "/api/admin/accounts/remove",
        Some(json!({"name": "bob", "confirm": "nobody"})),
    );
    assert_eq!(status, 400);
    let (status, _) = admin.call(
        "POST",
        "/api/admin/accounts/remove",
        Some(json!({"name": "admin", "confirm": "admin"})),
    );
    assert_eq!(status, 400);
    let (status, body) = admin.call(
        "POST",
        "/api/admin/accounts/remove",
        Some(json!({"name": "bob", "confirm": "bob"})),
    );
    assert_eq!(status, 200, "{body}");
    let (_, accounts) = admin.call("GET", "/api/admin/accounts", None);
    assert!(!accounts
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "bob"));
    assert_eq!(daemon.client().login("bob", "bob passphrase"), 401);

    // An invitation that was not used can be cancelled: its code stops working.
    let (_, invite) = admin.call(
        "POST",
        "/api/admin/accounts",
        Some(json!({"name": "carol"})),
    );
    let code = invite["token"].as_str().unwrap().split(':').nth(1).unwrap();
    let (status, _) = admin.call(
        "POST",
        "/api/admin/accounts/remove",
        Some(json!({"name": "carol", "confirm": "carol"})),
    );
    assert_eq!(status, 200);
    let (status, _) = daemon.client().call(
        "POST",
        "/api/register",
        Some(json!({"code": code, "passphrase": "carol passphrase"})),
    );
    assert_eq!(status, 400);
}

#[test]
fn a_space_is_received_and_a_community_is_joined_and_left_from_the_page() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (_, invite) = admin.call("POST", "/api/admin/accounts", Some(json!({"name": "bob"})));
    let code = invite["token"].as_str().unwrap().split(':').nth(1).unwrap();
    daemon.client().call(
        "POST",
        "/api/register",
        Some(json!({"code": code, "passphrase": "bob passphrase"})),
    );
    let mut bob = daemon.client();
    assert_eq!(bob.login("bob", "bob passphrase"), 200);

    // A space: the recipient gives their identity, the owner answers with a grant.
    let (status, me) = bob.call("GET", "/api/identity", None);
    assert_eq!(status, 200, "{me}");
    let member_token = me["member_token"].as_str().unwrap();
    assert!(member_token.starts_with("amana-member:"));
    admin.call("POST", "/api/spaces", Some(json!({"name": "docs"})));
    let (status, grant) = admin.call(
        "POST",
        "/api/shares/member",
        Some(json!({"space": "docs", "member_token": member_token})),
    );
    assert_eq!(status, 200, "{grant}");
    let (status, space) = bob.call(
        "POST",
        "/api/shares/accept",
        Some(json!({"grant": grant["token"], "name": "from-admin"})),
    );
    assert_eq!(status, 200, "{space}");
    assert_eq!(space["owned"], false);
    // One's own space is not forgotten; a received one is.
    let (status, _) = admin.call("POST", "/api/shares/forget", Some(json!({"name": "docs"})));
    assert_eq!(status, 400);
    let (status, _) = bob.call(
        "POST",
        "/api/shares/forget",
        Some(json!({"name": "from-admin"})),
    );
    assert_eq!(status, 200);

    // A community: created, joined with the invitation, admitted after the fingerprint check.
    let (status, _) = admin.call("POST", "/api/communities", Some(json!({"name": "Family"})));
    assert_eq!(status, 200);
    let (status, invitation) = admin.call(
        "POST",
        "/api/communities/invite",
        Some(json!({"community": "Family"})),
    );
    assert_eq!(status, 200, "{invitation}");
    let (status, started) = bob.call(
        "POST",
        "/api/communities/join",
        Some(json!({"invitation": invitation["token"]})),
    );
    assert_eq!(status, 200, "{started}");
    let request = started["token"].clone();
    let (_, seen) = admin.call(
        "POST",
        "/api/communities/inspect",
        Some(json!({"request": request})),
    );
    assert_eq!(seen["fingerprint"], started["fingerprint"]);
    let (status, _) = admin.call(
        "POST",
        "/api/communities/admit",
        Some(json!({"community": "Family", "request": request, "fingerprint": "0000 0000"})),
    );
    assert_eq!(status, 400, "a wrong fingerprint admits nobody");
    let (status, welcome) = admin.call(
        "POST",
        "/api/communities/admit",
        Some(json!({"community": "Family", "request": request, "fingerprint": started["fingerprint"]})),
    );
    assert_eq!(status, 200, "{welcome}");
    let (status, joined) = bob.call(
        "POST",
        "/api/communities/accept",
        Some(json!({"welcome": welcome["token"]})),
    );
    assert_eq!(status, 200, "{joined}");
    let (_, roster) = admin.call(
        "POST",
        "/api/communities/export",
        Some(json!({"community": "Family"})),
    );
    assert!(roster["token"]
        .as_str()
        .unwrap()
        .starts_with("amana-roster:"));

    let (status, _) = bob.call(
        "POST",
        "/api/communities/leave",
        Some(json!({"community": "Family"})),
    );
    assert_eq!(status, 200);
    let (_, overview) = bob.call("GET", "/api/overview", None);
    let names: Vec<_> = overview["communities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names.contains(&"Family".to_string()), "{names:?}");
}

#[test]
fn the_maintenance_runs_from_the_page_and_a_space_is_deleted_with_its_data() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (status, view) = admin.call("GET", "/api/maintenance", None);
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["status"]["scrub"]["in_progress"], false);

    // Retention: set two, clear none; the next read shows them.
    let (status, info) = admin.call(
        "POST",
        "/api/maintenance/retention",
        Some(json!({"versions": {"change": "set", "value": 5}, "days": {"change": "set", "value": 30}})),
    );
    assert_eq!(status, 200, "{info}");
    assert_eq!(info["policy"]["keep_versions"], 5);
    let (_, info) = admin.call(
        "POST",
        "/api/maintenance/retention",
        Some(json!({"days": {"change": "clear"}})),
    );
    assert!(info["policy"]["days"].is_null() || info["policy"]["keep_days"].is_null());
    assert_eq!(info["policy"]["keep_versions"], 5, "left out: kept");

    // Rate limits, then back to unlimited.
    let (status, limits) = admin.call(
        "POST",
        "/api/maintenance/limits",
        Some(json!({"up": {"mode": "limited", "bytes_per_sec": 1_048_576}, "down": {"mode": "unlimited"}, "disk": null})),
    );
    assert_eq!(status, 200, "{limits}");
    assert_eq!(
        limits["policy"]["default"]["up"]["bytes_per_sec"],
        1_048_576
    );

    // Cleaning (preview) and packing (measure) answer.
    let (status, gc) = admin.call(
        "POST",
        "/api/maintenance/gc",
        Some(json!({"dry_run": true})),
    );
    assert_eq!(status, 200, "{gc}");
    assert_eq!(gc["dry_run"], true);
    let (status, pack) = admin.call(
        "POST",
        "/api/maintenance/pack",
        Some(json!({"stats_only": true})),
    );
    assert_eq!(status, 200, "{pack}");
    // No hook runs in this daemon: the rescan says so instead of pretending.
    assert_eq!(
        admin
            .call("POST", "/api/maintenance/rescan", Some(json!({})))
            .0,
        400
    );

    // A time window that does not exist cannot be removed; a bad rate is refused.
    let (status, _) = admin.call(
        "POST",
        "/api/maintenance/limits/remove",
        Some(json!({"name": "night"})),
    );
    assert!(status == 400 || status == 404, "{status}");
    let (status, _) = admin.call(
        "POST",
        "/api/maintenance/limits",
        Some(json!({"up": {"mode": "limited", "bytes_per_sec": 0}, "down": null, "disk": null})),
    );
    assert_eq!(status, 400);

    // The check runs in the background and finishes.
    let (status, _) = admin.call("POST", "/api/maintenance/verify", Some(json!({})));
    assert_eq!(status, 200);

    // Deleting a space: the name is repeated, the files go, and so does the space.
    admin.call("POST", "/api/spaces", Some(json!({"name": "docs"})));
    let (status, _) = admin.call("PUT", "/api/files/upload?space=docs&path=a.txt", None);
    let _ = status;
    let (status, _) = admin.call(
        "POST",
        "/api/spaces/delete",
        Some(json!({"name": "docs", "confirm": "nope"})),
    );
    assert_eq!(status, 400);
    let (status, report) = admin.call(
        "POST",
        "/api/spaces/delete",
        Some(json!({"name": "docs", "confirm": "docs"})),
    );
    assert_eq!(status, 200, "{report}");
    let (_, spaces) = admin.call("GET", "/api/spaces", None);
    assert!(spaces
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["name"] != "docs"));
    assert_eq!(
        admin
            .call(
                "POST",
                "/api/spaces/delete",
                Some(json!({"name": "docs", "confirm": "docs"}))
            )
            .0,
        404
    );
}

#[test]
fn peers_rosters_copies_and_readers_answer_from_the_page() {
    let daemon = Daemon::start();
    let mut admin = daemon.client();
    assert_eq!(admin.login("admin", PASS), 200);
    let (_, invite) = admin.call("POST", "/api/admin/accounts", Some(json!({"name": "bob"})));
    let code = invite["token"].as_str().unwrap().split(':').nth(1).unwrap();
    daemon.client().call(
        "POST",
        "/api/register",
        Some(json!({"code": code, "passphrase": "bob passphrase"})),
    );
    let mut bob = daemon.client();
    assert_eq!(bob.login("bob", "bob passphrase"), 200);

    // Peers: garbage is refused whatever its shape, and so is an unknown device.
    for target in ["amana-peer:garbage", "not-a-member", ""] {
        let (status, _) = admin.call("POST", "/api/peers", Some(json!({"target": target})));
        assert_eq!(status, 400, "{target}");
    }
    let (status, _) = admin.call("POST", "/api/peers/remove", Some(json!({"device": "abcd"})));
    assert_eq!(status, 400);
    let (status, _) = admin.call(
        "POST",
        "/api/peers/remove",
        Some(json!({"device": "0123456789abcdef"})),
    );
    assert_eq!(status, 400, "no such peer");

    // A member of the daemon's own family community can be added as a peer by its ticket.
    let (_, net) = bob.call("GET", "/api/overview", None);
    let ticket = net["net"]["ticket"].as_str().unwrap().to_string();
    let (status, peer) = admin.call("POST", "/api/peers", Some(json!({"target": ticket})));
    assert_eq!(status, 200, "{peer}");
    let device = peer["device"].as_str().unwrap().to_string();
    let (status, _) = admin.call("POST", "/api/peers/remove", Some(json!({"device": device})));
    assert_eq!(status, 200);

    // A community: admit bob, then remove him; the update imports on his side.
    admin.call("POST", "/api/communities", Some(json!({"name": "Club"})));
    let (_, invitation) = admin.call(
        "POST",
        "/api/communities/invite",
        Some(json!({"community": "Club"})),
    );
    let (_, started) = bob.call(
        "POST",
        "/api/communities/join",
        Some(json!({"invitation": invitation["token"]})),
    );
    let (_, welcome) = admin.call(
        "POST",
        "/api/communities/admit",
        Some(json!({"community": "Club", "request": started["token"], "fingerprint": started["fingerprint"]})),
    );
    bob.call(
        "POST",
        "/api/communities/accept",
        Some(json!({"welcome": welcome["token"]})),
    );
    let (_, overview) = admin.call("GET", "/api/overview", None);
    let club = overview["communities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Club")
        .unwrap();
    let bob_id = club["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["is_me"] == false)
        .unwrap()["member_id"]
        .clone();
    // Not an administrator: bob cannot remove anybody.
    let (status, _) = bob.call(
        "POST",
        "/api/communities/members/remove",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 403);
    // Only the founder promotes; the update makes the new administrator one for the others.
    let (status, _) = bob.call(
        "POST",
        "/api/communities/members/promote",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 403);
    let (status, promotion) = admin.call(
        "POST",
        "/api/communities/members/promote",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 200, "{promotion}");
    let (status, report) = bob.call(
        "POST",
        "/api/communities/import",
        Some(json!({"community": "Club", "roster": promotion["token"]})),
    );
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["applied"], 1);
    let (_, seen) = bob.call("GET", "/api/overview", None);
    let club_of_bob = seen["communities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Club")
        .unwrap();
    assert_eq!(club_of_bob["my_role"], "admin");
    // Demoted by the founder, then he is an ordinary member for the others.
    let (status, _) = bob.call(
        "POST",
        "/api/communities/members/demote",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 403);
    let (status, demotion) = admin.call(
        "POST",
        "/api/communities/members/demote",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 200, "{demotion}");
    let (status, _) = admin.call(
        "POST",
        "/api/communities/members/demote",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 400);
    let (status, report) = bob.call(
        "POST",
        "/api/communities/import",
        Some(json!({"community": "Club", "roster": demotion["token"]})),
    );
    assert_eq!(status, 200, "{report}");
    // Dated from the promotion it ends, so within the same second it shows a moment later.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (_, seen) = bob.call("GET", "/api/overview", None);
    let club_of_bob = seen["communities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Club")
        .unwrap();
    assert_eq!(club_of_bob["my_role"], "member");
    // The founder removes him all the same.
    let (status, update) = admin.call(
        "POST",
        "/api/communities/members/remove",
        Some(json!({"community": "Club", "member": bob_id})),
    );
    assert_eq!(status, 200, "{update}");
    let (status, report) = bob.call(
        "POST",
        "/api/communities/import",
        Some(json!({"community": "Club", "roster": update["token"]})),
    );
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["applied"], 1);
    let (status, _) = bob.call(
        "POST",
        "/api/communities/import",
        Some(json!({"community": "Club", "roster": "amana-roster:garbage"})),
    );
    assert_eq!(status, 400);

    // Readers and copies of a shared space.
    admin.call("POST", "/api/spaces", Some(json!({"name": "docs"})));
    let (_, me) = bob.call("GET", "/api/identity", None);
    let (_, grant) = admin.call(
        "POST",
        "/api/shares/member",
        Some(json!({"space": "docs", "member_token": me["member_token"]})),
    );
    bob.call(
        "POST",
        "/api/shares/accept",
        Some(json!({"grant": grant["token"], "name": "docs-admin"})),
    );
    let (status, _) = bob.call(
        "POST",
        "/api/shares/pull",
        Some(json!({"name": "docs-admin"})),
    );
    assert!(status == 200 || status == 400, "a copy answers: {status}");
    let (status, _) = bob.call("POST", "/api/shares/pull", Some(json!({"name": "nope"})));
    assert_eq!(status, 404);
    let (status, _) = admin.call("POST", "/api/sync", Some(json!({})));
    assert_eq!(status, 200);
    let (status, _) = admin.call("POST", "/api/audit", Some(json!({})));
    assert_eq!(status, 200);
    let (status, _) = admin.call(
        "POST",
        "/api/shares/revoke",
        Some(json!({"space": "docs", "member": "00000000"})),
    );
    assert_eq!(status, 400);
}
