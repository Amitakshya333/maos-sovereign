//! Wave 3 true end-to-end mail verification (seat P4).
//!
//! Boots the REAL daemon stack (`SovereignConfig::load` ->
//! `build_app_services` -> `build_app_state` -> `server::build_router`,
//! served with `into_make_service_with_connect_info` exactly like
//! `run_daemon`) and drives it over HTTP with Bearer [REDACTED]
//! Test 1 proves strict per-user mailbox isolation (admin cannot read
//! bodies). Test 2 proves two-daemon peer relay delivery over live HTTP
//! (`HybridMailBackend` on PC1 -> `POST /api/ring/mail/relay` on PC2),
//! plus replay and unknown-recipient fail-closed behavior.

use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::{IpCidr, RingMailConfig, RingMailPeerConfig, SovereignConfig};
use sovereign::ring_mail::HybridMailBackend;
use sovereign::ring_mail_relay::{sign_relay, PeerRelayEnvelope};
use sovereign::server::{
    build_app_state, build_router, generate_session_token, AppState,
};
use sovereign::services::build_app_services;
use sovereign_agent::ring::{MailCaller, MailTransport, OutgoingMail, RingStore};
use sovereign_kb::vault::{NewUser, UserStore};
use sovereign_safety::{default_user_mail_secret_path, store_secret_scoped};
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "maos_w3_e2e_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Boot {
    _tmp: TempDir,
    base_url: String,
    admin_token: String,
    state: AppState,
    handle: tokio::task::JoinHandle<()>,
}

/// Boot a real daemon on an ephemeral loopback port. `seed_users` are
/// `(user_id, bearer_token)` pairs inserted into `ring_users` before
/// services open the store.
async fn boot_daemon(label: &str, mail_toml: &str, seed_users: &[(&str, &str)]) -> Boot {
    let tmp = TempDir::new(label);
    let data_dir = tmp.path.join("data");
    let workspace = tmp.path.join("workspace");
    let bots = tmp.path.join("bots");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&bots).unwrap();
    for root in ["desktop", "downloads", "documents"] {
        fs::create_dir_all(tmp.path.join("roots").join(root)).unwrap();
    }
    let cfg_path = tmp.path.join("sovereign.toml");
    let toml = format!(
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nweb_gui_dist = \"./web-gui/dist\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\n[ring]\nenabled = true\n[ring.roots]\ndesktop = \"./roots/desktop\"\ndownloads = \"./roots/downloads\"\ndocuments = \"./roots/documents\"\n{mail_toml}"
    );
    fs::write(&cfg_path, toml).unwrap();
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    {
        let users = UserStore::open(UserStore::ring_db_path(&cfg.data_dir)).unwrap();
        for (user_id, token) in seed_users {
            users
                .add_user(
                    &NewUser::new(
                        user_id,
                        user_id,
                        vec!["member".to_owned()],
                        vec!["internal".to_owned()],
                        token,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
    }
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    audit.append(json!({ "kind": "w3_e2e_boot" })).unwrap();
    let services = build_app_services(&cfg, audit, None).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    assert!(state.ring.is_some(), "ring runtime must boot for mail E2E");
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    Boot {
        _tmp: tmp,
        base_url: format!("http://{addr}"),
        admin_token: token,
        state,
        handle,
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
}

async fn get_json(client: &reqwest::Client, base: &str, path: &str, token: &str) -> (u16, Value) {
    let resp = client
        .get(format!("{base}{path}"))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let value = resp.json::<Value>().await.unwrap_or(Value::Null);
    (status, value)
}

async fn put_account(
    client: &reqwest::Client,
    base: &str,
    admin_token: &str,
    user_id: &str,
    email: &str,
    display: &str,
) {
    let resp = client
        .put(format!("{base}/api/ring/mail/accounts/{user_id}"))
        .header("authorization", format!("Bearer {admin_token}"))
        .json(&json!({
            "email_address": email,
            "display_name": display,
            "smtp_username": "",
            "enabled": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "provisioning {user_id} ({email}) must succeed"
    );
}

fn messages_of(value: &Value) -> &Vec<Value> {
    value["messages"].as_array().expect("messages array")
}

const MAIL_TOML_LOCAL: &str = r#"[ring.mail]
enabled = true
smtp_host = "127.0.0.1"
smtp_port = 1025
smtp_tls = "none"
from_address = "daemon@maos.local"
allowed_recipient_domains = ["maos.local"]
local_domains = ["maos.local"]
reader = "local"
relay_enabled = false
"#;

const MAIL_TOML_PC2: &str = r#"[ring.mail]
enabled = true
smtp_host = "127.0.0.1"
smtp_port = 1025
smtp_tls = "none"
from_address = "daemon@branch.local"
allowed_recipient_domains = ["branch.local"]
allowed_host_cidrs = ["127.0.0.0/8"]
local_domains = ["branch.local"]
reader = "local"
relay_enabled = true
max_recipients = 10

[[ring.mail.peers]]
peer_id = "pc2"
name = "PC1 link"
base_url = "http://127.0.0.1:9"
cidr = "127.0.0.0/8"
domain = "maos.local"
enabled = true
"#;

#[tokio::test]
async fn priya_and_rahul_mailboxes_strictly_isolated_and_admin_cannot_read_bodies() {
    let boot = boot_daemon(
        "isolation",
        MAIL_TOML_LOCAL,
        &[("usr_priya", "tok-priya-e2e"), ("usr_rahul", "tok-rahul-e2e")],
    )
    .await;
    let client = http_client();
    let ring = boot.state.ring.clone().expect("ring runtime");
    put_account(
        &client,
        &boot.base_url,
        &boot.admin_token,
        "usr_priya",
        "priya@maos.local",
        "Priya",
    )
    .await;
    put_account(
        &client,
        &boot.base_url,
        &boot.admin_token,
        "usr_rahul",
        "rahul@maos.local",
        "Rahul",
    )
    .await;

    // Priya sends to Rahul through the real HybridMailBackend transport
    // (local delivery path) against the daemon's own ring store.
    let backend = HybridMailBackend::new(
        ring.store.clone(),
        boot.state.config.ring.mail.clone(),
        boot.state.config.data_dir.clone(),
    );
    let caller = MailCaller::new("usr_priya", false);
    let msg = OutgoingMail {
        from: "priya@maos.local".to_owned(),
        to: vec!["rahul@maos.local".to_owned()],
        cc: Vec::new(),
        subject: "E2E isolation ping".to_owned(),
        body: "for rahul only".to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
    };
    let sent_id = backend.send(&caller, &msg).await.unwrap();
    assert!(sent_id.starts_with('<'), "rfc message id: {sent_id}");

    // Rahul's inbox: exactly the Priya->Rahul mail.
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        "/api/ring/mail/messages?folder=inbox",
        "tok-rahul-e2e",
    )
    .await;
    assert_eq!(status, 200);
    let inbox = messages_of(&value);
    assert_eq!(inbox.len(), 1, "rahul inbox: {value}");
    assert_eq!(inbox[0]["subject"], json!("E2E isolation ping"));
    assert_eq!(inbox[0]["from_address"], json!("priya@maos.local"));
    let rahul_msg_id = inbox[0]["id"].as_str().unwrap().to_owned();

    // Owner detail read works and carries the body.
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        &format!("/api/ring/mail/messages/{rahul_msg_id}"),
        "tok-rahul-e2e",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["message"]["body_text"], json!("for rahul only"));

    // Priya's inbox is empty; her copy lives only in sent.
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        "/api/ring/mail/messages?folder=inbox",
        "tok-priya-e2e",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(messages_of(&value).len(), 0, "priya inbox must be empty: {value}");
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        "/api/ring/mail/messages?folder=sent",
        "tok-priya-e2e",
    )
    .await;
    assert_eq!(status, 200);
    let sent = messages_of(&value);
    assert_eq!(sent.len(), 1, "priya sent: {value}");
    assert_eq!(sent[0]["subject"], json!("E2E isolation ping"));

    // Cross-user detail read: 404 (never 403), zero body leak.
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        &format!("/api/ring/mail/messages/{rahul_msg_id}"),
        "tok-priya-e2e",
    )
    .await;
    assert_eq!(status, 404, "cross-user read must 404: {value}");
    assert!(!value.to_string().contains("for rahul only"));

    // Workstation admin: zero messages everywhere, 404 by id, but account
    // metadata listing still works.
    for folder in ["inbox", "sent"] {
        let (status, value) = get_json(
            &client,
            &boot.base_url,
            &format!("/api/ring/mail/messages?folder={folder}"),
            &boot.admin_token,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            messages_of(&value).len(),
            0,
            "admin {folder} must be empty: {value}"
        );
    }
    let (status, _) = get_json(
        &client,
        &boot.base_url,
        &format!("/api/ring/mail/messages/{rahul_msg_id}"),
        &boot.admin_token,
    )
    .await;
    assert_eq!(status, 404, "admin must not read another user's body");
    let (status, value) = get_json(
        &client,
        &boot.base_url,
        "/api/ring/mail/accounts",
        &boot.admin_token,
    )
    .await;
    assert_eq!(status, 200);
    let accounts = value["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2, "admin accounts metadata: {value}");
    let mut emails: Vec<&str> = accounts
        .iter()
        .map(|a| a["email_address"].as_str().unwrap())
        .collect();
    emails.sort_unstable();
    assert_eq!(emails, vec!["priya@maos.local", "rahul@maos.local"]);

    boot.handle.abort();
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn pc1_mail_cfg(port_b: u16) -> RingMailConfig {
    RingMailConfig {
        enabled: true,
        smtp_host: "127.0.0.1".to_owned(),
        smtp_port: 1025,
        smtp_tls: "none".to_owned(),
        smtp_username: String::new(),
        from_address: "daemon@maos.local".to_owned(),
        allowed_recipient_domains: vec!["maos.local".to_owned(), "branch.local".to_owned()],
        allowed_host_cidrs: vec![IpCidr::parse("127.0.0.0/8").unwrap()],
        ca_cert_path: None,
        relay_enabled: true,
        peers: vec![RingMailPeerConfig {
            peer_id: "pc2".to_owned(),
            name: "PC2".to_owned(),
            base_url: format!("http://127.0.0.1:{port_b}"),
            cidr: IpCidr::parse("127.0.0.0/8").unwrap(),
            ca_cert_path: None,
            tls_fingerprint: None,
            domain: "branch.local".to_owned(),
            enabled: true,
        }],
        local_domains: vec!["maos.local".to_owned()],
        max_recipients: 10,
        max_attachments: 0,
        max_attachment_mb: 0,
        send_delay_secs: 0,
        reader: "local".to_owned(),
        mailpit_api: String::new(),
        demo_server: None,
    }
}

fn manual_envelope(nonce: &str, to: &str) -> PeerRelayEnvelope {
    PeerRelayEnvelope {
        key_id: "pc2".to_owned(),
        daemon_id: "pc1-e2e".to_owned(),
        author_user_id: "usr_priya".to_owned(),
        from_addr: "priya@maos.local".to_owned(),
        to: vec![to.to_owned()],
        cc: Vec::new(),
        subject: "Manual relay probe".to_owned(),
        body_text: "probe body".to_owned(),
        ts: unix_now(),
        nonce: nonce.to_owned(),
        idempotency_key: format!("{nonce}-idem"),
    }
}

async fn post_relay(
    client: &reqwest::Client,
    base: &str,
    env: &PeerRelayEnvelope,
    secret: &[u8; 32],
) -> u16 {
    let signature = sign_relay(secret, env);
    let body = serde_json::to_string(env).unwrap();
    client
        .post(format!("{base}/api/ring/mail/relay"))
        .header("content-type", "application/json")
        .header("x-maos-peer-id", env.key_id.clone())
        .header("x-maos-signature", signature)
        .body(body)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn two_daemon_routers_peer_relay_end_to_end() {
    // Daemon B (PC2, branch.local) with a real HTTP listener.
    let boot_b = boot_daemon("pc2", MAIL_TOML_PC2, &[("usr_bob", "tok-bob-e2e")]).await;
    let client = http_client();
    put_account(
        &client,
        &boot_b.base_url,
        &boot_b.admin_token,
        "usr_bob",
        "bob@branch.local",
        "Bob",
    )
    .await;
    let port_b: u16 = boot_b
        .base_url
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();

    // Shared peer secret sealed on both sides under peer:{id} scopes.
    // NOTE (shipped contract): the sender signs with key_id = ITS peer
    // entry id for this link ("pc2") and the receiver resolves/seals by
    // that same id — so both daemons must configure the SAME link id.
    // The w3 prompt's asymmetric pc1/pc2 naming (seal peer:pc1 on PC2)
    // cannot interoperate with the shipped sender/receiver and gets a
    // fail-closed 401; flagged in w3_p4.DONE for coordinator decision.
    let secret_bytes: [u8; 32] = [42u8; 32];
    let secret_hex = hex::encode(secret_bytes);
    store_secret_scoped(
        &default_user_mail_secret_path(&boot_b.state.config.data_dir, "peer:pc2"),
        &secret_hex,
        "peer:pc2",
    )
    .unwrap();

    // PC1 in-process sender side: own store (priya account) + backend
    // configured with peer pc2 pointing at Daemon B.
    let pc1_tmp = TempDir::new("pc1");
    let pc1_store = Arc::new(RingStore::open(pc1_tmp.path.join("ring.sqlite")).unwrap());
    pc1_store
        .upsert_mail_account("usr_priya", "priya@maos.local", "Priya", "priya", true)
        .unwrap();
    store_secret_scoped(
        &default_user_mail_secret_path(&pc1_tmp.path, "peer:pc2"),
        &secret_hex,
        "peer:pc2",
    )
    .unwrap();
    let backend = HybridMailBackend::new(
        pc1_store.clone(),
        pc1_mail_cfg(port_b),
        pc1_tmp.path.clone(),
    );
    let caller = MailCaller::new("usr_priya", false);
    let msg = OutgoingMail {
        from: "priya@maos.local".to_owned(),
        to: vec!["bob@branch.local".to_owned()],
        cc: Vec::new(),
        subject: "Cross-peer hello".to_owned(),
        body: "Hello Bob from PC1.".to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
    };
    backend.send(&caller, &msg).await.unwrap();

    // Bob reads the relayed mail on Daemon B.
    let (status, value) = get_json(
        &client,
        &boot_b.base_url,
        "/api/ring/mail/messages?folder=inbox",
        "tok-bob-e2e",
    )
    .await;
    assert_eq!(status, 200);
    let inbox = messages_of(&value);
    assert_eq!(inbox.len(), 1, "bob inbox after relay: {value}");
    assert_eq!(inbox[0]["source"], json!("peer"));
    assert_eq!(inbox[0]["from_address"], json!("priya@maos.local"));
    assert_eq!(inbox[0]["subject"], json!("Cross-peer hello"));
    let bob_msg_id = inbox[0]["id"].as_str().unwrap().to_owned();
    let (status, value) = get_json(
        &client,
        &boot_b.base_url,
        &format!("/api/ring/mail/messages/{bob_msg_id}"),
        "tok-bob-e2e",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["message"]["body_text"], json!("Hello Bob from PC1."));
    assert_eq!(value["message"]["source"], json!("peer"));

    // Replay: the identical signed envelope twice. First delivery 200,
    // second must be rejected. NOTE: the w3 prompt says 403, but the
    // shipped receiver contract (Wave 2, unchanged by integration)
    // returns 409 replay_detected — pinned here as-is and flagged in
    // w3_p4.DONE for the coordinator to reconcile.
    let env = manual_envelope("w3-replay-nonce-1", "bob@branch.local");
    assert_eq!(
        post_relay(&client, &boot_b.base_url, &env, &secret_bytes).await,
        200
    );
    assert_eq!(
        post_relay(&client, &boot_b.base_url, &env, &secret_bytes).await,
        409,
        "replayed nonce must be rejected (409 replay_detected)"
    );

    // Unknown recipient on PC2: fail-closed rejection, nothing stored.
    let env_unknown = manual_envelope("w3-unknown-nonce-1", "carol@branch.local");
    assert_eq!(
        post_relay(&client, &boot_b.base_url, &env_unknown, &secret_bytes).await,
        403,
        "unknown local recipient must reject fail-closed"
    );
    let (status, value) = get_json(
        &client,
        &boot_b.base_url,
        "/api/ring/mail/messages?folder=inbox",
        "tok-bob-e2e",
    )
    .await;
    assert_eq!(status, 200);
    // 1 relayed + 1 manual probe delivery; replay/unknown added nothing.
    assert_eq!(messages_of(&value).len(), 2, "bob inbox final: {value}");

    boot_b.handle.abort();
}


