//! Talks to a real coordinator over a socket, with a hand-rolled HTTP client.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use mito_coordinator::{Config, spawn_local};

/// Returns (status, lowercased headers + body).
async fn request(base: &str, method: &str, path: &str, token: Option<&str>) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    let req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Connection: close\r\nContent-Length: 0\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, text)
}

async fn local() -> (std::sync::Arc<mito_coordinator::Coordinator>, String, String) {
    let (c, url) = spawn_local(Config { admin_token: Some("admintoken".into()), ..Config::default() }).await.unwrap();
    (c, url, "admintoken".into())
}

#[tokio::test]
async fn query_tokens_only_work_on_the_event_stream() {
    let (_c, url, admin) = local().await;
    assert_eq!(request(&url, "GET", &format!("/api/cluster?token={admin}"), None).await.0, 401);
    assert_eq!(request(&url, "GET", "/api/cluster", Some(&admin)).await.0, 200);
    // Not a WebSocket upgrade, so it is rejected for that, not for auth.
    let (status, _) = request(&url, "GET", &format!("/api/events?token={admin}"), None).await;
    assert_ne!(status, 401);
    assert_eq!(request(&url, "GET", "/api/events?token=wrong", None).await.0, 401);
}

#[tokio::test]
async fn only_admins_clean() {
    let (c, url, admin) = local().await;
    let (code, _) = c.new_pairing_code(mito_proto::Role::Client);
    let client = c.pair(&code, "phone").unwrap().token;
    assert_eq!(request(&url, "POST", "/api/devices/nowhere/clean", None).await.0, 401);
    assert_eq!(request(&url, "POST", "/api/devices/nowhere/clean", Some(&client)).await.0, 403);
    // An admin gets as far as finding out there is no such device.
    assert_eq!(request(&url, "POST", "/api/devices/nowhere/clean", Some(&admin)).await.0, 404);
}

#[tokio::test]
async fn admins_list_and_revoke_tokens() {
    let (c, url, admin) = local().await;
    let (code, _) = c.new_pairing_code(mito_proto::Role::Client);
    let client = c.pair(&code, "phone").unwrap().token;

    assert_eq!(request(&url, "GET", "/api/tokens", Some(&client)).await.0, 403);
    let (status, body) = request(&url, "GET", "/api/tokens", Some(&admin)).await;
    assert_eq!(status, 200);
    assert!(body.contains("\"name\":\"phone\"") && !body.contains(&client));
    let id = c.list_tokens()[0].id.clone();

    assert_eq!(request(&url, "DELETE", "/api/tokens/deadbeef", Some(&admin)).await.0, 404);
    assert_eq!(request(&url, "DELETE", &format!("/api/tokens/{id}"), Some(&admin)).await.0, 200);
    assert_eq!(request(&url, "GET", "/api/cluster", Some(&client)).await.0, 401);
}

#[tokio::test]
async fn dashboard_serves_the_shared_scripts_under_the_csp() {
    let (_c, url, _admin) = local().await;
    for (path, kind) in [
        ("/shared/loom.js", "text/javascript"),
        ("/shared/agent-events.js", "text/javascript"),
        ("/shared/ansi.js", "text/javascript"),
        ("/shared/loom.css", "text/css"),
    ] {
        let (status, res) = request(&url, "GET", path, None).await;
        let res = res.to_lowercase();
        assert_eq!(status, 200, "{path}");
        assert!(res.contains(&format!("content-type: {kind}")), "{path}");
        assert!(res.contains("x-content-type-options: nosniff"), "{path}");
    }
    assert_eq!(request(&url, "GET", "/shared/nope.js", None).await.0, 404);
    assert_eq!(request(&url, "GET", "/shared/..%2FCargo.toml", None).await.0, 404);
}

#[tokio::test]
async fn responses_carry_security_headers() {
    let (_c, url, admin) = local().await;
    let (_, page) = request(&url, "GET", "/", None).await;
    let page = page.to_lowercase();
    assert!(page.contains("x-content-type-options: nosniff"));
    assert!(page.contains("referrer-policy: no-referrer"));
    assert!(page.contains("content-security-policy: default-src 'self'"));
    let (_, api) = request(&url, "GET", "/api/cluster", Some(&admin)).await;
    let api = api.to_lowercase();
    assert!(api.contains("x-content-type-options: nosniff") && api.contains("referrer-policy: no-referrer"));
    let (_, js) = request(&url, "GET", "/app.js", None).await;
    assert!(js.to_lowercase().contains("x-content-type-options: nosniff"));
}

#[tokio::test]
async fn only_admins_change_shares() {
    let (c, url, admin) = local().await;
    let (code, _) = c.new_pairing_code(mito_proto::Role::Client);
    let client = c.pair(&code, "phone").unwrap().token;
    assert_eq!(request(&url, "PUT", "/api/devices/any/share", None).await.0, 401);
    assert_eq!(request(&url, "PUT", "/api/devices/any/share", Some(&client)).await.0, 403);
    // An admin gets past the gate (this body is empty, so the request is rejected for that instead).
    let status = request(&url, "PUT", "/api/devices/any/share", Some(&admin)).await.0;
    assert!(status != 401 && status != 403, "{status}");
}

async fn post_json(base: &str, path: &str, token: &str, body: &str) -> u16 {
    let addr = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[tokio::test]
async fn input_to_a_job_without_pty_is_409() {
    let (c, url, admin) = local().await;
    let plain = c.submit(mito_proto::JobSpec::shell("echo hi")).unwrap();
    let mut with_pty = mito_proto::JobSpec::shell("echo hi");
    with_pty.pty = Some(mito_proto::PtySize { cols: 80, rows: 24 });
    let queued = c.submit(with_pty).unwrap();

    let input = |id: &str| format!("/api/jobs/{id}/input");
    assert_eq!(post_json(&url, &input(&plain.id), &admin, r#"{"data":"x"}"#).await, 409, "no terminal");
    assert_eq!(post_json(&url, &input(&queued.id), &admin, r#"{"data":"x"}"#).await, 409, "not running");
    assert_eq!(post_json(&url, &format!("/api/jobs/{}/resize", plain.id), &admin, r#"{"cols":80,"rows":24}"#).await, 409);
    assert_eq!(post_json(&url, &input("nope"), &admin, r#"{"data":"x"}"#).await, 404);
    assert_eq!(post_json(&url, &format!("/api/jobs/{}/resize", queued.id), &admin, r#"{"cols":0,"rows":24}"#).await, 400);

    let (code, _) = c.new_pairing_code(mito_proto::Role::Worker);
    let worker = c.pair(&code, "box").unwrap().token;
    assert_eq!(post_json(&url, &input(&queued.id), &worker, r#"{"data":"x"}"#).await, 403);
    let (code, _) = c.new_pairing_code(mito_proto::Role::Client);
    let client = c.pair(&code, "phone").unwrap().token;
    assert_eq!(post_json(&url, &input(&plain.id), &client, r#"{"data":"x"}"#).await, 409, "clients may send input");
}

async fn post_status_body(base: &str, path: &str, token: &str, body: &str) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    (text.split_whitespace().nth(1).unwrap().parse().unwrap(), text)
}

#[tokio::test]
async fn continue_refuses_what_cannot_be_continued() {
    let (c, url, admin) = local().await;
    let cont = |id: &str| format!("/api/jobs/{id}/continue");
    let body = r#"{"prompt":"go on"}"#;
    assert_eq!(post_status_body(&url, &cont("nope"), &admin, body).await.0, 404);

    let shell = c.submit(mito_proto::JobSpec::shell("echo hi")).unwrap();
    assert_eq!(post_status_body(&url, &cont(&shell.id), &admin, body).await.0, 409, "not an agent job");

    let agent = c
        .submit(mito_proto::JobSpec::new(mito_proto::JobKind::Agent { agent: "claude".into(), prompt: "x".into(), args: vec![] }))
        .unwrap();
    let (status, text) = post_status_body(&url, &cont(&agent.id), &admin, body).await;
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("still queued"), "{text}");
    assert_eq!(post_status_body(&url, &cont(&agent.id), &admin, r#"{"prompt":" "}"#).await.0, 400);

    // Continuations are made through /continue only.
    let mut spec = mito_proto::JobSpec::shell("echo hi");
    spec.continues = Some(agent.id.clone());
    assert_eq!(post_status_body(&url, "/api/jobs", &admin, &serde_json::to_string(&spec).unwrap()).await.0, 400);

    let (code, _) = c.new_pairing_code(mito_proto::Role::Worker);
    let worker = c.pair(&code, "box").unwrap().token;
    assert_eq!(post_status_body(&url, &cont(&agent.id), &worker, body).await.0, 403);
    assert_eq!(post_status_body(&url, &cont(&agent.id), "wrong", body).await.0, 401);
}

#[tokio::test]
async fn sessions_list_agent_jobs_newest_first() {
    let (c, url, admin) = local().await;
    let agent = |p: &str| mito_proto::JobSpec::new(mito_proto::JobKind::Agent { agent: "claude".into(), prompt: p.into(), args: vec![] });
    let a = c.submit(agent("first")).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let b = c.submit(agent(&"long ".repeat(60))).unwrap();
    c.submit(mito_proto::JobSpec::shell("echo not a session")).unwrap();

    let (status, text) = request(&url, "GET", "/api/sessions?limit=50", Some(&admin)).await;
    assert_eq!(status, 200, "{text}");
    let body: serde_json::Value = serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap().trim()).unwrap_or_else(|_| {
        // chunked: take the JSON array out of the body
        let start = text.find('[').unwrap();
        serde_json::from_str(&text[start..=text.rfind(']').unwrap()]).unwrap()
    });
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], b.id.as_str());
    assert_eq!(items[1]["id"], a.id.as_str());
    assert_eq!(items[0]["title"].as_str().unwrap().chars().count(), 120);
    assert_eq!(items[0]["state"], "queued");
    assert_eq!(items[0]["resumable"], false);
    assert!(items[0]["summary"].is_null() && items[0]["group"].is_null() && items[0]["device_id"].is_null());
    assert_eq!(request(&url, "GET", "/api/sessions?limit=1", Some(&admin)).await.0, 200);
    assert_eq!(request(&url, "GET", "/api/sessions", None).await.0, 401);
}

#[tokio::test]
async fn the_standby_pulls_copies_and_nothing_else() {
    let (c, url, admin) = local().await;
    let (code, _) = c.new_pairing_code(mito_proto::Role::Client);
    let client = c.pair(&code, "phone").unwrap().token;
    assert_eq!(request(&url, "GET", "/api/replica", Some(&client)).await.0, 403);

    let (status, text) = request(&url, "GET", "/api/replica", Some(&admin)).await;
    assert_eq!(status, 200);
    let version: u64 = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("x-mito-version: ").map(|v| v.trim().parse().unwrap())).unwrap();
    assert!(text.contains("SQLite format 3"));
    assert_eq!(request(&url, "GET", &format!("/api/replica?since={version}"), Some(&admin)).await.0, 304);
    assert_eq!(request(&url, "POST", "/api/stepdown", Some(&admin)).await.0, 409, "the main coordinator doesn't step down");

    // A device with the app becomes the standby and gets a token for copies.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let device = mito_proto::DeviceInfo {
        device_id: "dev-desk".into(),
        name: "desk".into(),
        platform: mito_proto::Platform::Other,
        os_version: String::new(),
        arch: String::new(),
        hostname: String::new(),
        backends: vec![],
        agents: vec![],
        tags: vec![],
        max_concurrent_jobs: 1,
        reserve_mb: 0,
        worker_version: String::new(),
        remote_share: true,
        can_standby: true,
        toolchains: vec![],
        workspaces: false,
    };
    let hello = mito_proto::WorkerMsg::Hello { protocol: mito_proto::PROTOCOL_VERSION, token: admin.clone(), device, resources: Default::default(), running_jobs: vec![], paused_jobs: vec![] };
    c.worker_connected(hello, tx).unwrap();
    c.set_standby(Some("desk")).unwrap();
    let token = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|m| match m {
            mito_proto::CoordMsg::Standby { token } => token,
            _ => None,
        })
        .unwrap();
    assert_eq!(request(&url, "GET", "/api/replica?addr=10.0.0.9:7070", Some(&token)).await.0, 200);
    assert_eq!(request(&url, "GET", "/api/jobs", Some(&token)).await.0, 403);
    assert_eq!(request(&url, "GET", "/api/tokens", Some(&token)).await.0, 403);
    let (_, body) = request(&url, "GET", "/api/cluster", Some(&admin)).await;
    assert!(body.contains("\"fallbacks\":[\"10.0.0.9:7070\"]"), "{body}");
}
