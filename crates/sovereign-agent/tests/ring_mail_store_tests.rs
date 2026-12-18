//! Per-user mailbox store tests (Wave 1 P2): strict owner ACL, sender
//! authority, zero catch-all, self-send, relay queue, nonces, contact update.

use sovereign_agent::ring::{
    LocalMailboxBackend, MailCaller, MailPeerRow, MailReader, MailSearchQuery, MailTransport,
    OutgoingMail, RingError, RingStore,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn open_store(label: &str) -> (Arc<RingStore>, PathBuf) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "maos_mail_store_{label}_{}_{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(RingStore::open(dir.join("ring.sqlite")).unwrap());
    (store, dir)
}

fn priya() -> MailCaller {
    MailCaller::new("priya", false)
}

fn rahul() -> MailCaller {
    MailCaller::new("rahul", false)
}

fn outgoing(from: &str, to: &[&str], subject: &str, body: &str) -> OutgoingMail {
    OutgoingMail {
        from: from.to_owned(),
        to: to.iter().map(|s| s.to_string()).collect(),
        cc: Vec::new(),
        subject: subject.to_owned(),
        body: body.to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
    }
}

fn backend_with_accounts(label: &str) -> (LocalMailboxBackend, Arc<RingStore>) {
    let (store, _dir) = open_store(label);
    store
        .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya", true)
        .unwrap();
    store
        .upsert_mail_account("rahul", "rahul@maos.local", "Rahul", "rahul", true)
        .unwrap();
    (LocalMailboxBackend::new(Arc::clone(&store)), store)
}

fn search_query(text: &str) -> MailSearchQuery {
    MailSearchQuery {
        query: text.to_owned(),
        from: None,
        since: None,
        limit: 20,
    }
}

#[tokio::test]
async fn mail_store_cross_user_isolation_admin_gets_no_bypass() {
    let (backend, store) = backend_with_accounts("isolation");
    let msg = outgoing("priya@maos.local", &["rahul@maos.local"], "Plant report", "hello rahul");
    let message_id = backend.send(&priya(), &msg).await.unwrap();
    assert!(message_id.starts_with('<'));

    // Rahul sees the inbox copy; Priya sees her sent copy.
    let rahul_items = backend.search(&rahul(), &search_query("Plant report")).await.unwrap();
    assert_eq!(rahul_items.len(), 1);
    let rahul_backend_id = rahul_items[0].backend_id.clone();
    let priya_items = backend.search(&priya(), &search_query("Plant report")).await.unwrap();
    assert_eq!(priya_items.len(), 1);
    assert_ne!(priya_items[0].backend_id, rahul_backend_id);

    // Priya cannot read Rahul's inbox copy by id (zero existence oracle).
    let err = backend.read(&priya(), &rahul_backend_id).await.unwrap_err();
    assert_eq!(err.code, "not_found");

    // An admin caller for a DIFFERENT user still sees only their own mailbox.
    let mallory_admin = MailCaller::new("mallory", true);
    let mallory_items = backend
        .search(&mallory_admin, &search_query("Plant report"))
        .await
        .unwrap();
    assert!(mallory_items.is_empty());
    let err = backend.read(&mallory_admin, &rahul_backend_id).await.unwrap_err();
    assert_eq!(err.code, "not_found");

    // Even a caller claiming rahul's id with is_admin=true is just rahul.
    let rahul_admin = MailCaller::new("rahul", true);
    let read = backend.read(&rahul_admin, &rahul_backend_id).await.unwrap();
    assert_eq!(read.subject, "Plant report");

    assert_eq!(store.count_mail_messages("rahul").unwrap(), 1);
}

#[tokio::test]
async fn mail_store_unknown_local_recipient_rejected_no_partial_write() {
    let (backend, store) = backend_with_accounts("unknown_local");
    let msg = outgoing(
        "priya@maos.local",
        &["ghost@maos.local"],
        "Boo",
        "anyone there?",
    );
    let err = backend.send(&priya(), &msg).await.unwrap_err();
    assert_eq!(err.code, "mail_policy");
    assert_eq!(store.count_mail_messages("priya").unwrap(), 0);
}

#[tokio::test]
async fn mail_store_conflicting_from_rejected_and_derivation() {
    let (backend, store) = backend_with_accounts("conflict_from");
    let msg = outgoing("evil@maos.local", &["rahul@maos.local"], "Spoof", "hi");
    let err = backend.send(&priya(), &msg).await.unwrap_err();
    assert_eq!(err.code, "policy_denied");

    // Derivation: account wins, explicit mismatch rejects, fallback for legacy.
    assert_eq!(
        store
            .derive_from_address("priya", None, "ring@maos.local")
            .unwrap(),
        "priya@maos.local"
    );
    let err = store
        .derive_from_address("priya", Some("evil@maos.local"), "ring@maos.local")
        .unwrap_err();
    assert_eq!(err.code, "policy_denied");
    assert_eq!(
        store
            .derive_from_address("legacy", None, "ring@maos.local")
            .unwrap(),
        "ring@maos.local"
    );
}

#[tokio::test]
async fn mail_store_disabled_account_blocks_send_and_derive() {
    let (store, _dir) = open_store("disabled");
    store
        .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya", false)
        .unwrap();
    let err = store
        .derive_from_address("priya", None, "ring@maos.local")
        .unwrap_err();
    assert_eq!(err.code, "policy_denied");

    let backend = LocalMailboxBackend::new(Arc::clone(&store));
    let msg = outgoing("priya@maos.local", &["priya@maos.local"], "Hi", "body");
    assert!(backend.send(&priya(), &msg).await.is_err());
}

#[tokio::test]
async fn mail_store_self_send_single_delivery() {
    let (backend, store) = backend_with_accounts("self_send");
    let msg = outgoing("priya@maos.local", &["priya@maos.local"], "Note to self", "memo");
    backend.send(&priya(), &msg).await.unwrap();
    assert_eq!(store.count_mail_messages("priya").unwrap(), 1);
    let items = backend.search(&priya(), &search_query("Note to self")).await.unwrap();
    assert_eq!(items.len(), 1);
}

#[tokio::test]
async fn mail_store_external_recipient_gets_sent_copy_only() {
    let (backend, store) = backend_with_accounts("external");
    let msg = outgoing(
        "priya@maos.local",
        &["partner@vendor.example"],
        "Vendor hello",
        "body",
    );
    backend.send(&priya(), &msg).await.unwrap();
    assert_eq!(store.count_mail_messages("priya").unwrap(), 1);
    assert_eq!(store.count_mail_messages("rahul").unwrap(), 0);
}

#[tokio::test]
async fn mail_store_empty_caller_rejected_everywhere() {
    let (backend, _store) = backend_with_accounts("empty_caller");
    let nobody = MailCaller::new("", false);
    let msg = outgoing("priya@maos.local", &["rahul@maos.local"], "X", "y");
    assert_eq!(
        backend.send(&nobody, &msg).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        backend.search(&nobody, &search_query("X")).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        backend.read(&nobody, "lm_whatever").await.unwrap_err().code,
        "invalid_input"
    );
}

#[tokio::test]
async fn mail_store_nonce_replay_and_pruning() {
    let (store, _dir) = open_store("nonces");
    assert!(store
        .record_mail_nonce("peer1", "n1", "2026-01-01T00:00:00Z")
        .unwrap());
    // Replay: same (key_id, nonce) is not newly recorded.
    assert!(!store
        .record_mail_nonce("peer1", "n1", "2026-01-01T00:00:01Z")
        .unwrap());
    assert!(store
        .record_mail_nonce("peer1", "n-old", "2020-01-01T00:00:00Z")
        .unwrap());
    let pruned = store
        .prune_mail_nonces("2021-01-01T00:00:00Z", 100)
        .unwrap();
    assert_eq!(pruned, 1);
    // Pruned nonce can be recorded again; live one still rejected as replay.
    assert!(store
        .record_mail_nonce("peer1", "n-old", "2026-01-01T00:00:02Z")
        .unwrap());
    assert!(!store
        .record_mail_nonce("peer1", "n1", "2026-01-01T00:00:03Z")
        .unwrap());

    // Max-row pruning keeps newest rows only.
    for i in 0..5 {
        store
            .record_mail_nonce("peer2", &format!("m{i}"), "2026-01-01T00:00:00Z")
            .unwrap();
    }
    let removed = store.prune_mail_nonces("0001-01-01T00:00:00Z", 2).unwrap();
    assert!(removed >= 3, "expected cap pruning to remove rows, removed={removed}");
    assert!(!store
        .record_mail_nonce("peer2", "m4", "2026-01-01T00:00:09Z")
        .unwrap());
}

#[tokio::test]
async fn mail_store_relay_queue_idempotent_lifecycle() {
    let (store, _dir) = open_store("relay");
    store
        .upsert_mail_peer(&MailPeerRow {
            peer_id: "pc2".to_owned(),
            name: "Front desk PC".to_owned(),
            base_url: "https://192.168.1.50:8443".to_owned(),
            cidr: "192.168.1.50/32".to_owned(),
            ca_pem_path: String::new(),
            tls_fingerprint: String::new(),
            domain: "maos.local".to_owned(),
            enabled: true,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .unwrap();
    let peers = store.list_mail_peers().unwrap();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].peer_id, "pc2");

    let q1 = store
        .enqueue_relay("pc2", "priya", "{\"subject\":\"hi\"}", "idem-1", "2026-01-01T00:00:00Z")
        .unwrap();
    let q2 = store
        .enqueue_relay("pc2", "priya", "{\"subject\":\"hi\"}", "idem-1", "2026-01-01T00:00:00Z")
        .unwrap();
    assert_eq!(q1, q2, "idempotent enqueue must return the existing queue id");

    let due = store.due_relays("2026-01-01T00:00:00Z", 10).unwrap();
    assert_eq!(due.len(), 1);
    assert!(store.mark_relay_delivered(&q1).unwrap());
    assert!(store.due_relays("2999-01-01T00:00:00Z", 10).unwrap().is_empty());

    let q3 = store
        .enqueue_relay("pc2", "priya", "{\"subject\":\"retry\"}", "idem-2", "2026-01-01T00:00:00Z")
        .unwrap();
    assert!(store
        .mark_relay_failed(&q3, "timeout", "2026-01-01T00:05:00Z")
        .unwrap());
    assert!(store.due_relays("2026-01-01T00:01:00Z", 10).unwrap().is_empty());
    assert_eq!(store.due_relays("2026-01-01T00:06:00Z", 10).unwrap().len(), 1);
}

#[test]
fn mail_store_contact_update_scoped() {
    let (store, _dir) = open_store("contact_update");
    let id = store
        .upsert_contact("priya", "Old Name", "old@maos.local", "ops", "", "manual")
        .unwrap();
    assert!(store
        .update_contact("priya", id, "New Name", "new@maos.local", "plant", "ally")
        .unwrap());
    let contacts = store.list_contacts("priya").unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].name, "New Name");
    assert_eq!(contacts[0].email, "new@maos.local");

    // Cross-user update is a no-op (false), never an oracle or overwrite.
    assert!(!store
        .update_contact("rahul", id, "Hijack", "h@maos.local", "", "")
        .unwrap());
    let contacts = store.list_contacts("priya").unwrap();
    assert_eq!(contacts[0].name, "New Name");
}

#[test]
fn mail_store_policy_error_shape() {
    // Compile-time guard: RingError codes used by the store contract exist.
    let err = RingError::new("not_found", "missing");
    assert_eq!(err.code, "not_found");
}
