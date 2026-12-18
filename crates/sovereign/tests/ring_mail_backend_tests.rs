use axum::extract::Path as AxumPath;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use sovereign::config::{IpCidr, RingMailConfig, RingMailDemoServerConfig};
use sovereign::ring_mail::{LettreTransport, MailpitReader, MailpitSupervisor};
use sovereign_agent::ring::{
    sha256_file, EmailAttachmentMeta, MailCaller, MailReader, MailSearchQuery, MailTransport,
    OutgoingMail,
};
use sovereign_safety::{
    default_user_mail_secret_path, load_secret, load_secret_scoped, store_secret,
    store_secret_scoped,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct TempDir {
    path: PathBuf,
}

struct HttpProxyEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl HttpProxyEnv {
    fn set() -> Self {
        let keys = ["HTTP_PROXY", "NO_PROXY", "no_proxy"];
        let old = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
        Self(old)
    }
}

impl Drop for HttpProxyEnv {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "maos_ring_mail_be_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_mail_cfg(smtp_host: &str, smtp_port: u16, mailpit_api: &str) -> RingMailConfig {
    RingMailConfig {
        enabled: true,
        smtp_host: smtp_host.to_owned(),
        smtp_port,
        smtp_tls: "none".to_owned(),
        smtp_username: String::new(),
        from_address: "ring@maos.local".to_owned(),
        allowed_recipient_domains: vec!["maos.local".to_owned()],
        allowed_host_cidrs: vec![
            IpCidr::parse("127.0.0.0/8").unwrap(),
            IpCidr::parse("::1/128").unwrap(),
        ],
        ca_cert_path: None,
        relay_enabled: false,
        peers: Vec::new(),
        local_domains: vec!["maos.local".to_owned()],
        max_recipients: 5,
        max_attachments: 5,
        max_attachment_mb: 10,
        send_delay_secs: 0,
        reader: "mailpit".to_owned(),
        mailpit_api: mailpit_api.to_owned(),
        demo_server: None,
    }
}

#[tokio::test]
async fn lettre_transport_delivers_to_local_listener() {
    let tmp = TempDir::new("smtp_listener");
    let att_path = tmp.path.join("report.txt");
    fs::write(&att_path, b"attachment-payload-bytes").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        write_half
            .write_all(b"220 localhost ESMTP test\r\n")
            .await
            .unwrap();

        let mut transcript = String::new();
        let mut in_data = false;
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            transcript.push_str(&line);
            if in_data {
                if line == ".\r\n" {
                    in_data = false;
                    write_half
                        .write_all(b"250 2.0.0 Ok: queued\r\n")
                        .await
                        .unwrap();
                }
                continue;
            }
            let upper = line.to_ascii_uppercase();
            if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                write_half
                    .write_all(b"250-localhost\r\n250 SIZE 10485760\r\n")
                    .await
                    .unwrap();
            } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                write_half.write_all(b"250 2.1.0 Ok\r\n").await.unwrap();
            } else if upper.starts_with("DATA") {
                in_data = true;
                write_half
                    .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await
                    .unwrap();
            } else if upper.starts_with("QUIT") {
                write_half.write_all(b"221 Bye\r\n").await.unwrap();
                break;
            } else {
                write_half.write_all(b"250 Ok\r\n").await.unwrap();
            }
        }
        transcript
    });

    let cfg = base_mail_cfg("127.0.0.1", port, "http://127.0.0.1:8025");
    let transport = LettreTransport::new(cfg, tmp.path.join("ring-mail.secret"));
    let msg = OutgoingMail {
        from: "ring@maos.local".to_owned(),
        to: vec!["priya.nair@maos.local".to_owned()],
        cc: Vec::new(),
        subject: "November summary".to_owned(),
        body: "Hello Priya, summary attached.".to_owned(),
        attachments: vec![EmailAttachmentMeta {
            name: "report.txt".to_owned(),
            abs_path: att_path.to_string_lossy().into_owned(),
            size: 24,
            sha256: sha256_file(&att_path).unwrap(),
            source: "downloads:/report.txt".to_owned(),
        }],
        in_reply_to: None,
    };

    let caller = MailCaller::new("local:operator", true);
    let msg_id = transport.send(&caller, &msg).await.unwrap();
    assert!(msg_id.starts_with('<'));

    let raw = server_task.await.unwrap();
    assert!(raw.contains("MAIL FROM:<ring@maos.local>"), "raw:\n{raw}");
    assert!(
        raw.contains("RCPT TO:<priya.nair@maos.local>"),
        "raw:\n{raw}"
    );
    assert!(raw.contains("Subject: November summary"), "raw:\n{raw}");
    assert!(raw.contains("filename=\"report.txt\""), "raw:\n{raw}");
}

#[tokio::test]
async fn transport_refuses_non_loopback_host() {
    let tmp = TempDir::new("refuse_non_loopback");
    // 192.0.2.1 is non-loopback; rejected before any TCP connect attempt.
    let cfg = base_mail_cfg("192.0.2.1", 25, "http://127.0.0.1:8025");
    let transport = LettreTransport::new(cfg, tmp.path.join("ring-mail.secret"));
    let msg = OutgoingMail {
        from: "ring@maos.local".to_owned(),
        to: vec!["priya@maos.local".to_owned()],
        cc: Vec::new(),
        subject: "Test".to_owned(),
        body: "Hello".to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
    };
    let caller = MailCaller::new("local:operator", true);
    let err = transport.send(&caller, &msg).await.unwrap_err();
    assert_eq!(err.code, "mail_policy");
}

#[tokio::test]
async fn transport_rechecks_recipient_domains_before_connecting() {
    let tmp = TempDir::new("recipient_domain");
    let cfg = base_mail_cfg("127.0.0.1", 1, "http://127.0.0.1:8025");
    let transport = LettreTransport::new(cfg, tmp.path.join("ring-mail.secret"));
    let msg = OutgoingMail {
        from: "ring@maos.local".to_owned(),
        to: vec!["priya@maos.local".to_owned()],
        cc: vec!["outside@example.com".to_owned()],
        subject: "Test".to_owned(),
        body: "Hello".to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
    };

    let caller = MailCaller::new("local:operator", true);
    let err = transport.send(&caller, &msg).await.unwrap_err();
    assert_eq!(err.code, "mail_policy");
}

#[tokio::test]
async fn mailpit_reader_parses_list_search_and_message() {
    let _proxy = HttpProxyEnv::set();
    async fn handle_messages() -> Json<Value> {
        Json(json!({
            "messages": [{
                "ID": "mp-1",
                "From": { "Name": "Rajesh Mehta", "Address": "r.mehta@maos.local" },
                "To": [{ "Name": "Ring", "Address": "ring@maos.local" }],
                "Subject": "Q3 budget review",
                "Created": "2026-12-03T10:00:00Z",
                "Snippet": "Please confirm 10:00 meeting.",
                "Attachments": 1
            }]
        }))
    }
    async fn handle_search() -> Json<Value> {
        Json(json!({
            "messages": [{
                "ID": "mp-2",
                "From": { "Name": "Priya Nair", "Address": "priya@maos.local" },
                "To": [{ "Name": "Ring", "Address": "ring@maos.local" }],
                "Subject": "Re: Handover",
                "Created": "2026-12-03T11:00:00Z",
                "Snippet": "Bring checklist.",
                "Attachments": 0
            }]
        }))
    }
    async fn handle_detail(AxumPath(id): AxumPath<String>) -> Json<Value> {
        Json(json!({
            "ID": id,
            "From": { "Name": "Rajesh Mehta", "Address": "r.mehta@maos.local" },
            "To": [{ "Name": "Ring", "Address": "ring@maos.local" }],
            "Cc": [],
            "Subject": "Q3 budget review",
            "Date": "2026-12-03T10:00:00Z",
            "Text": "Total budget is 10200.50.",
            "HTML": "",
            "Attachments": [{ "FileName": "Alpha_budget_Q3.xlsx", "Size": 8192 }]
        }))
    }

    let app = Router::new()
        .route("/api/v1/messages", get(handle_messages))
        .route("/api/v1/search", get(handle_search))
        .route("/api/v1/message/{id}", get(handle_detail));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = base_mail_cfg("127.0.0.1", 1025, &format!("http://{addr}"));
    let reader = MailpitReader::new(cfg).unwrap();

    let caller = MailCaller::new("local:operator", true);
    let listed = reader
        .search(
            &caller,
            &MailSearchQuery {
                query: String::new(),
                from: None,
                since: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].backend_id, "mp-1");
    assert!(listed[0].has_attachments);

    let searched = reader
        .search(
            &caller,
            &MailSearchQuery {
                query: "Handover".to_owned(),
                from: None,
                since: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].backend_id, "mp-2");

    let msg = reader.read(&caller, "mp-1").await.unwrap();
    assert_eq!(msg.from, "r.mehta@maos.local");
    assert_eq!(msg.body_text.as_deref(), Some("Total budget is 10200.50."));
    assert_eq!(msg.attachments.len(), 1);
    assert_eq!(msg.attachments[0].name, "Alpha_budget_Q3.xlsx");

    srv.abort();
}

#[test]
fn secret_store_roundtrip_and_file_is_not_plaintext() {
    let tmp = TempDir::new("secret_store");
    let secret_path = tmp.path.join("ring-mail.secret");
    assert_eq!(load_secret(&secret_path).unwrap(), None);

    // Pre-approval credential check fails with mail_unavailable when username set & secret missing.
    let mut cfg = base_mail_cfg("127.0.0.1", 1025, "http://127.0.0.1:8025");
    cfg.smtp_username = "operator".to_owned();
    let transport = LettreTransport::new(cfg, secret_path.clone());
    let caller = MailCaller::new("local:operator", true);
    let cred_err = transport.check_credentials(&caller).unwrap_err();
    assert_eq!(cred_err.code, "mail_unavailable");

    let secret = b"smtp-app-password-987654";
    store_secret(&secret_path, secret).unwrap();
    assert_eq!(
        load_secret(&secret_path).unwrap().as_deref(),
        Some(secret.as_slice())
    );
    transport.check_credentials(&caller).unwrap();

    #[cfg(windows)]
    {
        let raw = fs::read(&secret_path).unwrap();
        assert!(!raw.windows(secret.len()).any(|w| w == secret));
    }
}

#[test]
fn demo_server_sha_mismatch_refuses_start() {
    let tmp = TempDir::new("sha_mismatch");
    let fake_bin = tmp.path.join("mailpit.exe");
    fs::write(&fake_bin, b"not-real-mailpit").unwrap();
    let mut cfg = base_mail_cfg("127.0.0.1", 1025, "http://127.0.0.1:8025");
    cfg.demo_server = Some(RingMailDemoServerConfig {
        bin: fake_bin,
        sha256: "0".repeat(64),
    });
    let err = MailpitSupervisor::start(&cfg, &tmp.path).err().unwrap();
    assert!(err.contains("sha256 mismatch"), "err={err}");
}

#[tokio::test]
async fn lettre_transport_rejects_attachment_toctou_and_symlink() {
    let tmp = TempDir::new("att_toctou");
    let att_path = tmp.path.join("report.txt");
    fs::write(&att_path, b"modified-after-approval!!").unwrap();

    let cfg = base_mail_cfg("127.0.0.1", 25, "http://127.0.0.1:8025");
    let transport = LettreTransport::new(cfg.clone(), tmp.path.join("ring-mail.secret"));

    // Size/SHA mismatch fails closed before SMTP send with mail_policy.
    let mismatch_msg = OutgoingMail {
        from: "ring@maos.local".to_owned(),
        to: vec!["priya.nair@maos.local".to_owned()],
        cc: Vec::new(),
        subject: "Tampered".to_owned(),
        body: "Body".to_owned(),
        attachments: vec![EmailAttachmentMeta {
            name: "report.txt".to_owned(),
            abs_path: att_path.to_string_lossy().into_owned(),
            size: 24,
            sha256: "00".repeat(32),
            source: "downloads:/report.txt".to_owned(),
        }],
        in_reply_to: None,
    };
    let caller = MailCaller::new("local:operator", true);
    let err = transport.send(&caller, &mismatch_msg).await.unwrap_err();
    assert_eq!(err.code, "mail_policy");

    // Non-regular file (directory or symlink) also fails closed with mail_policy.
    let dir_att = tmp.path.join("subdir");
    fs::create_dir_all(&dir_att).unwrap();
    let dir_msg = OutgoingMail {
        attachments: vec![EmailAttachmentMeta {
            name: "subdir".to_owned(),
            abs_path: dir_att.to_string_lossy().into_owned(),
            size: 0,
            sha256: "00".repeat(32),
            source: "downloads:/subdir".to_owned(),
        }],
        ..mismatch_msg.clone()
    };
    assert_eq!(
        transport.send(&caller, &dir_msg).await.unwrap_err().code,
        "mail_policy"
    );

    let link_path = tmp.path.join("link.txt");
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(&att_path, &link_path);
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&att_path, &link_path);
    if link_res.is_ok() {
        let link_msg = OutgoingMail {
            attachments: vec![EmailAttachmentMeta {
                name: "link.txt".to_owned(),
                abs_path: link_path.to_string_lossy().into_owned(),
                size: 25,
                sha256: "00".repeat(32),
                source: "downloads:/link.txt".to_owned(),
            }],
            ..mismatch_msg
        };
        assert_eq!(
            transport.send(&caller, &link_msg).await.unwrap_err().code,
            "mail_policy"
        );
    }
}

#[tokio::test]
async fn mailpit_reader_blocks_redirects_and_resolves_hostname() {
    let redirect_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&redirect_hits);
    let target_app = Router::new().route(
        "/secret",
        get(move || {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "messages": [] }))
            }
        }),
    );
    let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_addr = target_listener.local_addr().unwrap();
    let target_srv = tokio::spawn(async move {
        let _ = axum::serve(target_listener, target_app).await;
    });

    let redirect_target = format!("http://{target_addr}/secret");
    let redir_app = Router::new().route(
        "/api/v1/messages",
        get(move || {
            let loc = redirect_target.clone();
            async move { axum::response::Redirect::temporary(&loc) }
        }),
    );
    let redir_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redir_addr = redir_listener.local_addr().unwrap();
    let redir_srv = tokio::spawn(async move {
        let _ = axum::serve(redir_listener, redir_app).await;
    });

    let cfg = base_mail_cfg("127.0.0.1", 1025, &format!("http://{redir_addr}"));
    let reader = MailpitReader::new(cfg).unwrap();
    let caller = MailCaller::new("local:operator", true);
    let err = reader
        .search(
            &caller,
            &MailSearchQuery {
                query: String::new(),
                from: None,
                since: None,
                limit: 5,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "mail_unavailable");
    assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);

    // Hostname URL (`localhost`) resolves and pins SocketAddr via ClientBuilder::resolve.
    let host_app = Router::new().route(
        "/api/v1/messages",
        get(|| async { Json(json!({ "messages": [] })) }),
    );
    let host_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host_port = host_listener.local_addr().unwrap().port();
    let host_srv = tokio::spawn(async move {
        let _ = axum::serve(host_listener, host_app).await;
    });
    let host_cfg = base_mail_cfg("127.0.0.1", 1025, &format!("http://localhost:{host_port}"));
    let host_reader = MailpitReader::new(host_cfg).unwrap();
    let items = host_reader
        .search(
            &caller,
            &MailSearchQuery {
                query: String::new(),
                from: None,
                since: None,
                limit: 5,
            },
        )
        .await
        .unwrap();
    assert!(items.is_empty());

    target_srv.abort();
    redir_srv.abort();
    host_srv.abort();
}

fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|n| n.to_str()) == Some("target") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn ci_grep_guard_zero_dangerous_tls_flags() {
    let crates_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let mut rs_files = Vec::new();
    collect_rs_files(&crates_dir, &mut rs_files);
    assert!(!rs_files.is_empty());

    let forbidden = [
        concat!("danger_accept_", "invalid_certs"),
        concat!("accept_invalid_", "hostnames"),
    ];
    let mut hits = Vec::new();
    for path in rs_files {
        let content = fs::read_to_string(&path).unwrap();
        for pat in forbidden {
            if content.contains(pat) {
                hits.push(format!("{}: {pat}", path.display()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "forbidden TLS verification bypasses found in crates/: {hits:?}"
    );
}

#[test]
fn scoped_secret_per_user_isolation_and_non_overwrite() {
    let tmp = TempDir::new("scoped_secret_isolation");
    let alice = "local:alice";
    let bob = "usr_bob";

    let alice_path = default_user_mail_secret_path(&tmp.path, alice);
    let bob_path = default_user_mail_secret_path(&tmp.path, bob);
    assert_ne!(alice_path, bob_path);
    assert!(!alice_path.to_string_lossy().contains("local:alice"));
    assert!(!bob_path.to_string_lossy().contains("usr_bob"));

    assert_eq!(load_secret_scoped(&alice_path, alice).unwrap(), None);
    assert_eq!(load_secret_scoped(&bob_path, bob).unwrap(), None);

    store_secret_scoped(&alice_path, "alice-smtp-pw-1", alice).unwrap();
    store_secret_scoped(&bob_path, "bob-smtp-pw-2", bob).unwrap();

    assert_eq!(
        load_secret_scoped(&alice_path, alice).unwrap().as_deref(),
        Some("alice-smtp-pw-1")
    );
    assert_eq!(
        load_secret_scoped(&bob_path, bob).unwrap().as_deref(),
        Some("bob-smtp-pw-2")
    );

    // Updating Bob's secret must not affect Alice's secret.
    store_secret_scoped(&bob_path, "bob-smtp-pw-updated", bob).unwrap();
    assert_eq!(
        load_secret_scoped(&alice_path, alice).unwrap().as_deref(),
        Some("alice-smtp-pw-1")
    );
    assert_eq!(
        load_secret_scoped(&bob_path, bob).unwrap().as_deref(),
        Some("bob-smtp-pw-updated")
    );

    // On Windows, DPAPI entropy binds the blob to its logical user scope.
    #[cfg(windows)]
    {
        assert!(load_secret_scoped(&alice_path, bob).is_err());
        assert!(load_secret(&alice_path).is_err());
    }
}
