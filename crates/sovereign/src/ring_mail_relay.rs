//! Peer-to-peer mail relay receiver + SSRF-guarded endpoint probe (Wave 2).
//!
//! Inbound relay (`POST /api/ring/mail/relay`, mounted in `server.rs`
//! outside the Bearer `require_auth` layer) authenticates peers with an
//! `X-MAOS-Peer-Id` + `X-MAOS-Signature` HMAC-SHA256 pair — never a Bearer
//! token. Every check fails closed and errors stay generic (no oracle for
//! peer existence, CIDR membership, or recipient validity):
//!
//! 1. `relay_enabled` must be on;
//! 2. the peer must resolve (store rows shadow `[ring.mail].peers` config)
//!    and be enabled;
//! 3. the TCP source IP must be inside the peer's declared CIDR;
//! 4. the peer secret (sealed per-user store, scope `peer:{id}`) must
//!    verify the signature over the canonical payload in constant time;
//! 5. body size cap, timestamp skew, RT07 header validation;
//! 6. anti-spoofing: sender domain must equal the peer's declared domain
//!    and must never forge a local domain;
//! 7. every local recipient must resolve to an enabled account whose user
//!    record (when present in `ring_users`) is enabled;
//! 8. replay defense via the nonce table (recorded before delivery).
//!
//! The canonical payload is the `\n`-join of
//! `{key_id, daemon_id, author_user_id, from_addr, to.join(","), subject,
//! body_hash, ts, nonce, idempotency_key}` where `body_hash` is the hex
//! SHA-256 of the body text. `cc` is deliberately not signed (parity with
//! the Wave-1 contract); recipients are still re-validated after delivery
//! checks.

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sovereign_agent::code_tools::sha256_hex;
use sovereign_agent::ring::{
    now_utc_rfc3339, sanitize_or_validate_inbound_headers, MailMessageRow, RingError, RingStore,
};
use sovereign_safety::{
    default_user_mail_secret_path, hmac_sha256, load_secret_scoped,
};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::{ip_in_cidrs, IpCidr, RingMailConfig};
use crate::server::AppState;

/// Maximum accepted relay body size (bytes of `body_text`).
pub const RELAY_MAX_BODY_BYTES: usize = 1024 * 1024;
/// Maximum accepted |sender_ts - now| skew (seconds).
pub const RELAY_MAX_SKEW_SECS: i64 = 300;
/// Nonce retention cap applied on each accepted delivery.
const NONCE_PRUNE_MAX_ROWS: usize = 100_000;
/// Nonces older than this are pruned opportunistically.
const NONCE_TTL_SECS: i64 = 86_400;

fn peer_id_header_name() -> axum::http::HeaderName {
    axum::http::HeaderName::from_static("x-maos-peer-id")
}

fn signature_header_name() -> axum::http::HeaderName {
    axum::http::HeaderName::from_static("x-maos-signature")
}

/// Signed relay envelope posted by a peer daemon.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct PeerRelayEnvelope {
    pub key_id: String,
    pub daemon_id: String,
    pub author_user_id: String,
    pub from_addr: String,
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub ts: i64,
    pub nonce: String,
    pub idempotency_key: String,
}

/// Generic relay rejection. `error` is a stable machine-readable code;
/// messages never reveal which check failed beyond the status class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayReject {
    pub status: u16,
    pub error: &'static str,
}

impl RelayReject {
    fn new(status: u16, error: &'static str) -> Self {
        Self { status, error }
    }
}

/// Canonical signed payload for `env` (see module docs).
pub fn relay_canonical(env: &PeerRelayEnvelope) -> String {
    let body_hash = sha256_hex(env.body_text.as_bytes());
    [
        env.key_id.as_str(),
        env.daemon_id.as_str(),
        env.author_user_id.as_str(),
        env.from_addr.as_str(),
        &env.to.join(","),
        env.subject.as_str(),
        &body_hash,
        &env.ts.to_string(),
        env.nonce.as_str(),
        env.idempotency_key.as_str(),
    ]
    .join("\n")
}

/// Hex HMAC-SHA256 signature of the canonical payload under `secret`.
pub fn sign_relay(secret: &[u8], env: &PeerRelayEnvelope) -> String {
    let digest = hmac_sha256(secret, relay_canonical(env).as_bytes());
    hex::encode(digest)
}

fn constant_time_eq32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn verify_signature(secret: &[u8], env: &PeerRelayEnvelope, signature_hex: &str) -> bool {
    let Ok(provided) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    if provided.len() != 32 {
        return false;
    }
    let mut provided_arr = [0u8; 32];
    provided_arr.copy_from_slice(&provided);
    let expected = hmac_sha256(secret, relay_canonical(env).as_bytes());
    constant_time_eq32(&provided_arr, &expected)
}

/// Peer secrets are sealed as hex text of the raw key; a non-hex secret
/// falls back to its raw bytes so operator-supplied passphrases still work.
pub fn peer_key_bytes(secret: &str) -> Vec<u8> {
    let trimmed = secret.trim();
    if trimmed.len() == 64 {
        if let Ok(bytes) = hex::decode(trimmed) {
            return bytes;
        }
    }
    trimmed.as_bytes().to_vec()
}

struct ResolvedPeer {
    cidr: IpCidr,
    domain: String,
    enabled: bool,
}

/// Merge store peers over config peers. A store row shadows the config
/// entry with the same id; an unparseable store CIDR fails closed (the
/// peer simply does not resolve). Store read errors also fail closed.
fn resolve_peer(
    store: &RingStore,
    mail_cfg: &RingMailConfig,
    peer_id: &str,
) -> Option<ResolvedPeer> {
    match store.list_mail_peers() {
        Ok(peers) => {
            if let Some(row) = peers.into_iter().find(|p| p.peer_id == peer_id) {
                let cidr = IpCidr::parse(&row.cidr).ok()?;
                return Some(ResolvedPeer {
                    cidr,
                    domain: row.domain,
                    enabled: row.enabled,
                });
            }
        }
        Err(_) => return None,
    }
    mail_cfg
        .peers
        .iter()
        .find(|p| p.peer_id == peer_id)
        .map(|p| ResolvedPeer {
            cidr: p.cidr,
            domain: p.domain.clone(),
            enabled: p.enabled,
        })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Format unix seconds as RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
fn rfc3339_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Verify a peer relay envelope and deliver it into the local mailbox(es).
///
/// `user_enabled` maps a mail-account `user_id` to its `ring_users`
/// enabled flag (`None` = no user record, e.g. a workstation-local mailbox,
/// in which case the account's own `enabled` flag governs). Returns the
/// msg_id of the first delivered copy.
pub fn verify_and_deliver_peer_relay(
    store: &RingStore,
    mail_cfg: &RingMailConfig,
    data_dir: &Path,
    user_enabled: &dyn Fn(&str) -> Option<bool>,
    source_ip: IpAddr,
    signature_hex: &str,
    env: &PeerRelayEnvelope,
) -> Result<String, RelayReject> {
    if !mail_cfg.relay_enabled {
        return Err(RelayReject::new(503, "relay_disabled"));
    }
    if env.key_id.trim().is_empty() || env.to.is_empty() {
        return Err(RelayReject::new(400, "invalid_input"));
    }
    // Cheap size guards run before any hashing of attacker-controlled bytes.
    if env.body_text.len() > RELAY_MAX_BODY_BYTES {
        return Err(RelayReject::new(400, "invalid_input"));
    }
    if mail_cfg.max_recipients > 0 && env.to.len() + env.cc.len() > mail_cfg.max_recipients {
        return Err(RelayReject::new(400, "invalid_input"));
    }

    let peer = resolve_peer(store, mail_cfg, &env.key_id)
        .filter(|p| p.enabled)
        .ok_or_else(|| RelayReject::new(401, "unauthorized"))?;
    if !peer.cidr.contains(source_ip) {
        return Err(RelayReject::new(401, "unauthorized"));
    }

    let scope = format!("peer:{}", env.key_id);
    let secret = load_secret_scoped(&default_user_mail_secret_path(data_dir, &scope), &scope)
        .ok()
        .flatten()
        .ok_or_else(|| RelayReject::new(401, "unauthorized"))?;
    let key = peer_key_bytes(&secret);
    if !verify_signature(&key, env, signature_hex) {
        return Err(RelayReject::new(401, "unauthorized"));
    }

    let now = unix_now();
    let skew = now - env.ts;
    if skew.abs() > RELAY_MAX_SKEW_SECS {
        tracing::warn!(
            peer = %env.key_id,
            skew_secs = skew,
            "peer relay timestamp outside accepted skew window"
        );
        return Err(RelayReject::new(403, "stale_timestamp"));
    }

    let (from_bare, to_bare, cc_bare, subject_clean) =
        sanitize_or_validate_inbound_headers(&env.from_addr, &env.to, &env.cc, &env.subject)
            .map_err(|_| RelayReject::new(400, "invalid_input"))?;

    // Anti-spoofing: the sender domain must be exactly the peer's declared
    // domain, and a peer may never claim a local domain as its own.
    let sender_domain = from_bare
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let peer_domain = peer.domain.trim().to_ascii_lowercase();
    let local_domains: Vec<String> = mail_cfg
        .local_domains
        .iter()
        .map(|d| d.trim().to_ascii_lowercase())
        .collect();
    if peer_domain.is_empty()
        || sender_domain != peer_domain
        || local_domains.iter().any(|d| d == &sender_domain)
    {
        return Err(RelayReject::new(403, "forbidden_sender"));
    }

    // Resolve every local recipient BEFORE writing anything: an unknown or
    // disabled local recipient rejects the whole delivery (no partials).
    // Non-local recipients are not ours to store and are skipped.
    let mut owners: Vec<String> = Vec::new();
    for addr in to_bare.iter().chain(cc_bare.iter()) {
        let domain = addr.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
        if !local_domains.iter().any(|d| d == &domain) {
            continue;
        }
        let account = store
            .get_mail_account_by_email(addr)
            .map_err(|_| RelayReject::new(503, "mail_unavailable"))?
            .ok_or_else(|| RelayReject::new(403, "recipient_unavailable"))?;
        if !account.enabled || user_enabled(&account.user_id) == Some(false) {
            return Err(RelayReject::new(403, "recipient_unavailable"));
        }
        if !owners.contains(&account.user_id) {
            owners.push(account.user_id.clone());
        }
    }
    if owners.is_empty() {
        return Err(RelayReject::new(403, "recipient_unavailable"));
    }

    // Replay defense: record the nonce before delivery so a crash mid-write
    // fails closed (a legitimate retry is rejected rather than duplicated).
    let fresh = store
        .record_mail_nonce(&env.key_id, &env.nonce, &rfc3339_from_unix(now))
        .map_err(|_| RelayReject::new(503, "mail_unavailable"))?;
    if !fresh {
        return Err(RelayReject::new(409, "replay_detected"));
    }
    let _ = store.prune_mail_nonces(
        &rfc3339_from_unix(now - NONCE_TTL_SECS),
        NONCE_PRUNE_MAX_ROWS,
    );

    let created_at = now_utc_rfc3339();
    let mut first_id = String::new();
    for owner in &owners {
        let digest = sha256_hex(
            format!("{}:{}:{owner}:{}", env.key_id, env.nonce, env.idempotency_key).as_bytes(),
        );
        let msg_id = format!("lm_{}", &digest[..24]);
        let row = MailMessageRow {
            msg_id: msg_id.clone(),
            owner_user_id: owner.clone(),
            folder: "inbox".to_owned(),
            from_addr: from_bare.clone(),
            from_user_id: None,
            to: to_bare.clone(),
            cc: cc_bare.clone(),
            subject: subject_clean.clone(),
            body_text: env.body_text.clone(),
            // Envelope carries no attachment payloads in Wave 2; metadata
            // shape is preserved for the detail API.
            attachments: Vec::new(),
            in_reply_to: None,
            message_id: format!("<{}@{}>", msg_id, sender_domain),
            source: "peer".to_owned(),
            is_read: false,
            created_at: created_at.clone(),
        };
        store
            .put_mail_message(&row)
            .map_err(|_| RelayReject::new(503, "mail_unavailable"))?;
        if first_id.is_empty() {
            first_id = msg_id;
        }
    }
    Ok(first_id)
}

/// SSRF-guarded probe of a configured mail endpoint. Resolves `host` once,
/// requires EVERY answer inside `allowed_host_cidrs`, requires TLS mode
/// (`smtp_tls != "none"`) for any non-loopback answer, then opens a bare
/// TCP connection (no bytes sent, nothing read — zero banner echo).
/// Returns generic `"reachable"` or a generic `mail_unavailable` error.
///
/// Note: a full TLS handshake probe would need a direct TLS client dep
/// (only transitive via lettre today, and Cargo.lock must not change);
/// connect-level reachability is what the settings UI surfaces.
pub async fn probe_mail_endpoint(
    mail_cfg: &RingMailConfig,
    host: &str,
    port: u16,
) -> Result<String, RingError> {
    let unavailable = || RingError::new("mail_unavailable", "mail endpoint unavailable");
    let host = host.trim();
    if port == 0 || host.is_empty() {
        return Err(unavailable());
    }
    // Resolve exactly once; IP literals skip DNS but take the same path.
    let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        match tokio::net::lookup_host((host, port)).await {
            Ok(iter) => iter.collect(),
            Err(_) => return Err(unavailable()),
        }
    };
    if addrs.is_empty() {
        return Err(unavailable());
    }
    // SSRF guard: EVERY answer must be inside the operator allow-list.
    if !addrs
        .iter()
        .all(|addr| ip_in_cidrs(addr.ip(), &mail_cfg.allowed_host_cidrs))
    {
        return Err(unavailable());
    }
    let any_non_loopback = addrs.iter().any(|addr| !addr.ip().is_loopback());
    if any_non_loopback && mail_cfg.smtp_tls.eq_ignore_ascii_case("none") {
        return Err(unavailable());
    }
    // Bare connect only: send nothing, read nothing (zero banner echo).
    match tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::TcpStream::connect(addrs[0]),
    )
    .await
    {
        Ok(Ok(_stream)) => Ok("reachable".to_owned()),
        _ => Err(unavailable()),
    }
}

/// `POST /api/ring/mail/relay` handler (mounted outside `require_auth`).
pub async fn relay_receiver(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<PeerRelayEnvelope>, JsonRejection>,
) -> Response {
    let Json(env) = match body {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid_input: {e}") })),
            )
                .into_response()
        }
    };
    let ring = match &state.ring {
        Some(r) => r.clone(),
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "ring_disabled" })),
            )
                .into_response()
        }
    };
    let header_peer = headers
        .get(peer_id_header_name())
        .and_then(|v| v.to_str().ok());
    if header_peer != Some(env.key_id.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let signature = headers
        .get(signature_header_name())
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let users = state.users.clone();
    let user_enabled = |user_id: &str| -> Option<bool> {
        users
            .find_by_id(user_id)
            .ok()
            .flatten()
            .map(|record| record.enabled)
    };
    match verify_and_deliver_peer_relay(
        &ring.store,
        &state.config.ring.mail,
        &state.config.data_dir,
        &user_enabled,
        addr.ip(),
        signature,
        &env,
    ) {
        Ok(msg_id) => (StatusCode::OK, Json(json!({ "ok": true, "id": msg_id }))).into_response(),
        Err(reject) => {
            let status =
                StatusCode::from_u16(reject.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (status, Json(json!({ "error": reject.error }))).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RingMailPeerConfig;
    use sovereign_agent::ring::MailPeerRow;
    use sovereign_safety::store_secret_scoped;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_mail_cfg() -> RingMailConfig {
        RingMailConfig {
            enabled: true,
            smtp_host: "127.0.0.1".to_owned(),
            smtp_port: 587,
            smtp_tls: "starttls".to_owned(),
            smtp_username: String::new(),
            from_address: "daemon@maos.local".to_owned(),
            allowed_recipient_domains: vec!["maos.local".to_owned()],
            allowed_host_cidrs: vec![IpCidr::parse("127.0.0.0/8").unwrap()],
            ca_cert_path: None,
            relay_enabled: true,
            peers: vec![],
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

    fn peer_secret_bytes() -> [u8; 32] {
        [7u8; 32]
    }

    fn valid_envelope(ts: i64) -> PeerRelayEnvelope {
        PeerRelayEnvelope {
            key_id: "peer1".to_owned(),
            daemon_id: "daemon-a".to_owned(),
            author_user_id: "usr_alice".to_owned(),
            from_addr: "alice@branch.local".to_owned(),
            to: vec!["bob@maos.local".to_owned()],
            cc: vec![],
            subject: "Hello".to_owned(),
            body_text: "Body text".to_owned(),
            ts,
            nonce: "nonce-1".to_owned(),
            idempotency_key: "idem-1".to_owned(),
        }
    }

    /// Temp store with bob's account + store peer1 (192.168.1.0/24,
    /// branch.local) and the sealed peer secret. Returns
    /// `(dir, store, cfg, secret_bytes)`.
    fn setup(bob_enabled: bool) -> (std::path::PathBuf, RingStore, RingMailConfig, [u8; 32]) {
        let dir = std::env::temp_dir().join(format!(
            "maos_w2_relay_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = RingStore::open(dir.join("ring.sqlite")).unwrap();
        store
            .upsert_mail_account("usr_bob", "bob@maos.local", "Bob", "bob", bob_enabled)
            .unwrap();
        store
            .upsert_mail_peer(&MailPeerRow {
                peer_id: "peer1".to_owned(),
                name: "branch".to_owned(),
                base_url: "https://192.168.1.9:7341".to_owned(),
                cidr: "192.168.1.0/24".to_owned(),
                ca_pem_path: String::new(),
                tls_fingerprint: String::new(),
                domain: "branch.local".to_owned(),
                enabled: true,
                created_at: now_utc_rfc3339(),
            })
            .unwrap();
        let secret = peer_secret_bytes();
        let secret_hex = hex::encode(secret);
        store_secret_scoped(
            &default_user_mail_secret_path(&dir, "peer:peer1"),
            &secret_hex,
            "peer:peer1",
        )
        .unwrap();
        (dir, store, test_mail_cfg(), secret)
    }

    fn src() -> IpAddr {
        "192.168.1.9".parse().unwrap()
    }

    fn deliver(
        store: &RingStore,
        cfg: &RingMailConfig,
        dir: &Path,
        user_enabled: &dyn Fn(&str) -> Option<bool>,
        source_ip: IpAddr,
        env: &PeerRelayEnvelope,
        secret: &[u8; 32],
    ) -> Result<String, RelayReject> {
        let sig = sign_relay(secret, env);
        verify_and_deliver_peer_relay(store, cfg, dir, user_enabled, source_ip, &sig, env)
    }

    #[test]
    fn canonical_payload_and_signature_vector() {
        let env = valid_envelope(1_700_000_000);
        let expected = [
            "peer1",
            "daemon-a",
            "usr_alice",
            "alice@branch.local",
            "bob@maos.local",
            "Hello",
            &sha256_hex(b"Body text"),
            "1700000000",
            "nonce-1",
            "idem-1",
        ]
        .join("\n");
        assert_eq!(relay_canonical(&env), expected);
        let expected_sig = hex::encode(hmac_sha256(&peer_secret_bytes(), expected.as_bytes()));
        assert_eq!(sign_relay(&peer_secret_bytes(), &env), expected_sig);
        assert!(verify_signature(&peer_secret_bytes(), &env, &expected_sig));
        assert!(!verify_signature(&[9u8; 32], &env, &expected_sig));
    }

    #[test]
    fn valid_peer_delivery_stores_inbox_message() {
        let (dir, store, cfg, secret) = setup(true);
        let env = valid_envelope(unix_now());
        let msg_id = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret)
            .expect("valid relay must deliver");
        let row = store.get_mail_message("usr_bob", &msg_id).unwrap();
        assert_eq!(row.folder, "inbox");
        assert_eq!(row.source, "peer");
        assert_eq!(row.from_addr, "alice@branch.local");
        assert_eq!(row.subject, "Hello");
        assert_eq!(row.body_text, "Body text");
        assert!(!row.is_read);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_config_peer_delivery() {
        let (dir, store, mut cfg, secret) = setup(true);
        store.delete_mail_peer("peer1").unwrap();
        cfg.peers.push(RingMailPeerConfig {
            peer_id: "peer1".to_owned(),
            name: "branch".to_owned(),
            base_url: "https://192.168.1.9:7341".to_owned(),
            cidr: IpCidr::parse("192.168.1.0/24").unwrap(),
            ca_cert_path: None,
            tls_fingerprint: None,
            domain: "branch.local".to_owned(),
            enabled: true,
        });
        let env = valid_envelope(unix_now());
        let msg_id = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret)
            .expect("config peer must deliver");
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 1);
        assert!(!msg_id.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_source_cidr_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let env = valid_envelope(unix_now());
        let err = deliver(
            &store,
            &cfg,
            &dir,
            &|_| None,
            "10.0.0.9".parse().unwrap(),
            &env,
            &secret,
        )
        .unwrap_err();
        assert_eq!(err.status, 401);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_signature_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        let sig = sign_relay(&secret, &env);
        env.subject = "Tampered".to_owned();
        let err = verify_and_deliver_peer_relay(
            &store,
            &cfg,
            &dir,
            &|_| None,
            src(),
            &sig,
            &env,
        )
        .unwrap_err();
        assert_eq!(err.status, 401);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replayed_nonce_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let env = valid_envelope(unix_now());
        deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap();
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spoofed_local_domain_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.from_addr = "mallory@maos.local".to_owned();
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 403);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreign_sender_domain_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.from_addr = "eve@other.local".to_owned();
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 403);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_recipient_account_rejected() {
        let (dir, store, cfg, secret) = setup(false);
        let env = valid_envelope(unix_now());
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_user_record_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let env = valid_envelope(unix_now());
        let err = deliver(
            &store,
            &cfg,
            &dir,
            &|id| {
                if id == "usr_bob" {
                    Some(false)
                } else {
                    None
                }
            },
            src(),
            &env,
            &secret,
        )
        .unwrap_err();
        assert_eq!(err.status, 403);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_local_recipient_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.to = vec!["carol@maos.local".to_owned()];
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 403);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_disabled_rejected() {
        let (dir, store, mut cfg, secret) = setup(true);
        cfg.relay_enabled = false;
        let env = valid_envelope(unix_now());
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 503);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_timestamp_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let env = valid_envelope(unix_now() - 3600);
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 403);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_body_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.body_text = "x".repeat(RELAY_MAX_BODY_BYTES + 1);
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crlf_subject_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.subject = "Hi\r\nBcc: victim@maos.local".to_owned();
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(store.count_mail_messages("usr_bob").unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_peer_and_disabled_peer_rejected() {
        let (dir, store, cfg, secret) = setup(true);
        let mut env = valid_envelope(unix_now());
        env.key_id = "ghost".to_owned();
        let err = deliver(&store, &cfg, &dir, &|_| None, src(), &env, &secret).unwrap_err();
        assert_eq!(err.status, 401);
        // Disabled store peer must fail before signature checks matter.
        let mut row = store.list_mail_peers().unwrap()[0].clone();
        row.enabled = false;
        store.upsert_mail_peer(&row).unwrap();
        let env2 = valid_envelope(unix_now());
        let err2 = deliver(&store, &cfg, &dir, &|_| None, src(), &env2, &secret).unwrap_err();
        assert_eq!(err2.status, 401);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_reachable_loopback() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut cfg = test_mail_cfg();
        cfg.smtp_tls = "none".to_owned();
        let result = probe_mail_endpoint(&cfg, "127.0.0.1", port).await.unwrap();
        assert_eq!(result, "reachable");
    }

    #[tokio::test]
    async fn probe_disallowed_host_rejected() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut cfg = test_mail_cfg();
        cfg.allowed_host_cidrs = vec![IpCidr::parse("10.0.0.0/8").unwrap()];
        let err = probe_mail_endpoint(&cfg, "127.0.0.1", port).await.unwrap_err();
        assert_eq!(err.code, "mail_unavailable");
    }

    #[tokio::test]
    async fn probe_nonloopback_requires_tls() {
        let mut cfg = test_mail_cfg();
        cfg.allowed_host_cidrs = vec![IpCidr::parse("203.0.113.0/24").unwrap()];
        cfg.smtp_tls = "none".to_owned();
        let err = probe_mail_endpoint(&cfg, "203.0.113.9", 587).await.unwrap_err();
        assert_eq!(err.code, "mail_unavailable");
    }

    #[tokio::test]
    async fn probe_unreachable_is_generic() {
        // Bind then drop to get a closed port.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut cfg = test_mail_cfg();
        cfg.smtp_tls = "none".to_owned();
        let err = probe_mail_endpoint(&cfg, "127.0.0.1", port).await.unwrap_err();
        assert_eq!(err.code, "mail_unavailable");
        assert!(!err.message.contains("127.0.0.1"));
    }
}



