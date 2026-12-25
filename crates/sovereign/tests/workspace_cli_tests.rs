//! Integration tests for `sovereign::workspace_cli` using mock axum servers
//! on `127.0.0.1:0`: clap parsing, mock round-trips for every subcommand,
//! the strict inbox resolve gate, and human-mode sanitization.

use axum::extract::{Path, Query};
use axum::routing::{get, patch as patch_route, post, put};
use axum::{Json, Router};
use clap::Parser;
use serde_json::{json, Value};
use sovereign::cli_output::TerminalCapabilities;
use sovereign::config::SovereignConfig;
use sovereign::daemon_client::DaemonClient;
use sovereign::workspace_cli::{
    confirmation_is_send, execute_inbox_resolve, format_contacts_human, format_inbox_human,
    format_mail_accounts_human, format_mail_message_human, format_mail_messages_human,
    format_mail_peers_human, format_memory_human, format_memory_journal_human,
    format_routine_runs_human, format_routines_human, inbox_allow_decision, inbox_item_is_strict,
    is_valid_brief_date, run_contacts_cli, run_inbox_cli_with_caps, run_mail_cli, run_memory_cli,
    run_routines_cli, ContactsCliArgs, ContactsCommand, InboxAllowDecision, InboxCliArgs,
    InboxCommand, MailCliArgs, MailCommand, MemoryCliArgs, MemoryCommand, RoutinesCliArgs,
    RoutinesCommand, WorkspaceCliError,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path as StdPath, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct TempEnv {
    root: PathBuf,
    cfg: SovereignConfig,
}

impl TempEnv {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "sovereign-workspace-cli-{label}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let data_dir = root.join("data");
        let workspace = root.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let cfg_path = root.join("sovereign.toml");
        let cfg_toml = format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"{}\"\nworkspace_root = \"{}\"\n",
            data_dir.to_string_lossy().replace('\\', "/"),
            workspace.to_string_lossy().replace('\\', "/"),
        );
        fs::write(&cfg_path, cfg_toml).unwrap();
        let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
        Self { root, cfg }
    }

    fn write_json(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        path
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

type Records = Arc<Mutex<Vec<Value>>>;

fn push_record(records: &Arc<Mutex<Vec<Value>>>, value: Value) {
    records.lock().unwrap().push(value);
}

struct MockServer {
    url: String,
    handle: JoinHandle<()>,
    records: Records,
}

impl MockServer {
    async fn spawn(app: Router, records: Records) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}"),
            handle,
            records,
        }
    }

    fn recorded(&self) -> Vec<Value> {
        self.records.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn routine_value() -> Value {
    json!({
        "id": "rt_1",
        "bot_id": "lead",
        "title_sentence": "Morning checks",
        "trigger_kind": "schedule",
        "schedule": "0 9 * * *",
        "recipe_id": "freeform",
        "enabled": true,
        "next_run_at": "2026-12-26T09:00:00Z",
        "last_status": "done",
        "last_run_at": "2026-12-25T09:00:00Z",
        "created_at": "2026-12-01T09:00:00Z",
    })
}

fn contact_value(id: i64) -> Value {
    json!({
        "id": id,
        "name": "Priya Nair",
        "email": "priya@example.local",
        "role": "supervisor",
        "aliases": "priya",
        "source": "manual",
        "use_count": 3,
        "created_at": "2026-12-01T09:00:00Z",
    })
}

fn mock_app(records: Records, inbox_items: Vec<Value>) -> Router {
    // Routines
    let r = Arc::clone(&records);
    let routines_list = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/routines", "query": q, "body": null}),
            );
            Json(json!({ "routines": [routine_value()] }))
        }
    });
    let r = Arc::clone(&records);
    let routines_create = post(move |Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/routines", "query": {}, "body": body}),
            );
            Json(json!({ "routine": routine_value() }))
        }
    });
    let r = Arc::clone(&records);
    let routine_patch = patch_route(move |Path(id): Path<String>, Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "PATCH", "route": "/api/routines/{id}", "id": id, "query": {}, "body": body}),
            );
            Json(json!({ "routine": routine_value() }))
        }
    });
    let r = Arc::clone(&records);
    let routine_delete = axum::routing::delete(move |Path(id): Path<String>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "DELETE", "route": "/api/routines/{id}", "id": id, "query": {}, "body": null}),
            );
            Json(json!({ "deleted": true, "id": id }))
        }
    });
    let r = Arc::clone(&records);
    let routine_run = post(move |Path(id): Path<String>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/routines/{id}/run", "id": id, "query": {}, "body": null}),
            );
            Json(json!({ "run_id": "rr_1", "routine_id": id }))
        }
    });
    let r = Arc::clone(&records);
    let routine_runs = get(
        move |Path(id): Path<String>, Query(q): Query<HashMap<String, String>>| {
            let r = Arc::clone(&r);
            async move {
                push_record(
                    &r,
                    json!({"method": "GET", "route": "/api/routines/{id}/runs", "id": id, "query": q, "body": null}),
                );
                Json(json!({
                    "runs": [{
                        "id": "rt_run_1",
                        "routine_id": id,
                        "run_id": "rr_1",
                        "triggered_at": "2026-12-25T09:00:00Z",
                        "status": "completed",
                        "summary": "done",
                    }],
                }))
            }
        },
    );

    // Inbox
    let r = Arc::clone(&records);
    let items_for_list = inbox_items.clone();
    let inbox_list = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        let items = items_for_list.clone();
        let needs_you = items.len() as u64;
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/inbox", "query": q, "body": null}),
            );
            Json(json!({
                "items": items,
                "counts": { "needs_you": needs_you, "fyi": 0, "done": 0 },
            }))
        }
    });
    let r = Arc::clone(&records);
    let inbox_resolve = post(move |Path(id): Path<String>, Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            let action = body
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/inbox/{id}/resolve", "id": id, "query": {}, "body": body}),
            );
            Json(json!({
                "item": { "item_id": id, "tab": "done", "title": "Mock item" },
                "card_status": if action == "deny" { "denied" } else { "resolved" },
            }))
        }
    });
    let r = Arc::clone(&records);
    let brief_get = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        async move {
            let date = q
                .get("date")
                .cloned()
                .unwrap_or_else(|| "2026-01-01".to_owned());
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/inbox/brief", "query": q, "body": null}),
            );
            Json(json!({
                "date": date,
                "llm_used": false,
                "sections": { "summary": "Mock brief" },
            }))
        }
    });
    let r = Arc::clone(&records);
    let brief_put = put(move |Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "PUT", "route": "/api/inbox/brief", "query": {}, "body": body}),
            );
            Json(json!({
                "date": body.get("date").cloned().unwrap_or(Value::Null),
                "sections": body.get("sections").cloned().unwrap_or(Value::Null),
                "llm_used": false,
            }))
        }
    });

    // Mail
    let r = Arc::clone(&records);
    let mail_list = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/ring/mail/messages", "query": q, "body": null}),
            );
            Json(json!({
                "reader": "none",
                "account": null,
                "messages": [{
                    "id": "lm_1",
                    "folder": "inbox",
                    "from_address": "sender@example.local",
                    "subject": "Hello",
                    "snippet": "hi there",
                    "source": "local",
                    "unread": true,
                    "sent_at": "2026-12-25T10:00:00Z",
                    "created_at": "2026-12-25T10:00:00Z",
                    "has_attachments": false,
                }],
            }))
        }
    });
    let r = Arc::clone(&records);
    let mail_show = get(move |Path(id): Path<String>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/ring/mail/messages/{id}", "id": id, "query": {}, "body": null}),
            );
            Json(json!({
                "message": {
                    "id": id,
                    "folder": "inbox",
                    "from_address": "sender@example.local",
                    "to_addresses": ["me@example.local"],
                    "cc_addresses": [],
                    "subject": "Hello",
                    "snippet": "hi there",
                    "body_text": "hello body",
                    "attachments": [{ "name": "note.txt", "size": 4 }],
                    "source": "local",
                    "unread": true,
                    "sent_at": "2026-12-25T10:00:00Z",
                    "created_at": "2026-12-25T10:00:00Z",
                    "has_attachments": true,
                },
            }))
        }
    });
    let r = Arc::clone(&records);
    let mail_read = post(move |Path(id): Path<String>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/ring/mail/messages/{id}/read", "id": id, "query": {}, "body": null}),
            );
            Json(json!({ "ok": true }))
        }
    });
    let r = Arc::clone(&records);
    let mail_accounts = get(move || {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/ring/mail/accounts", "query": {}, "body": null}),
            );
            Json(json!({
                "accounts": [{
                    "user_id": "usr_1",
                    "email_address": "me@example.local",
                    "display_name": "Me",
                    "smtp_username": "me",
                    "enabled": true,
                    "has_password": true,
                }],
            }))
        }
    });
    let r = Arc::clone(&records);
    let mail_peers = get(move || {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/ring/mail/peers", "query": {}, "body": null}),
            );
            Json(json!({
                "peers": [{
                    "id": "peer_1",
                    "name": "Peer One",
                    "host": "mail.example.local",
                    "port": 587,
                    "tls_mode": "starttls",
                    "allowed_domains": ["example.local"],
                    "enabled": true,
                    "created_at": "2026-12-01T09:00:00Z",
                }],
            }))
        }
    });
    let r = Arc::clone(&records);
    let mail_test = post(move |Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/ring/mail/test", "query": {}, "body": body}),
            );
            Json(json!({ "ok": true, "host": "mail.example.local", "port": 587 }))
        }
    });

    // Contacts
    let r = Arc::clone(&records);
    let contacts_list = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/ring/contacts", "query": q, "body": null}),
            );
            Json(json!({ "contacts": [contact_value(42)] }))
        }
    });
    let r = Arc::clone(&records);
    let contacts_add = post(move |Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/ring/contacts", "query": {}, "body": body}),
            );
            Json(contact_value(42))
        }
    });
    let r = Arc::clone(&records);
    let contact_patch = patch_route(move |Path(id): Path<i64>, Json(body): Json<Value>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "PATCH", "route": "/api/ring/contacts/{id}", "id": id, "query": {}, "body": body}),
            );
            Json(contact_value(id))
        }
    });
    let r = Arc::clone(&records);
    let contact_delete = axum::routing::delete(move |Path(id): Path<i64>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "DELETE", "route": "/api/ring/contacts/{id}", "id": id, "query": {}, "body": null}),
            );
            Json(json!({ "deleted": true, "id": id }))
        }
    });

    // Memory
    let r = Arc::clone(&records);
    let memory_list = get(move || {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/memory", "query": {}, "body": null}),
            );
            Json(json!({
                "items": [{
                    "id": 1,
                    "target": "user",
                    "bot_id": "lead",
                    "kind": "fact",
                    "key": "project",
                    "value": "Project status is green",
                    "inclusion": "always",
                    "updated_at": "2026-12-25T10:00:00Z",
                }],
            }))
        }
    });
    let r = Arc::clone(&records);
    let memory_journal = get(move |Query(q): Query<HashMap<String, String>>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "GET", "route": "/api/memory/journal", "query": q, "body": null}),
            );
            Json(json!({
                "entries": [{
                    "id": 7,
                    "journal_id": "mj_1",
                    "action": "upsert",
                    "kind": "fact",
                    "key": "project",
                    "summary": "saved project status",
                    "created_at": "2026-12-25T10:00:00Z",
                }],
            }))
        }
    });
    let r = Arc::clone(&records);
    let memory_undo = post(move |Path(id): Path<String>| {
        let r = Arc::clone(&r);
        async move {
            push_record(
                &r,
                json!({"method": "POST", "route": "/api/memory/undo/{id}", "id": id, "query": {}, "body": null}),
            );
            Json(json!({ "ok": true, "journal_id": id, "undone": 1 }))
        }
    });

    Router::new()
        .route("/api/routines", routines_list)
        .route("/api/routines", routines_create)
        .route("/api/routines/{id}", routine_patch)
        .route("/api/routines/{id}", routine_delete)
        .route("/api/routines/{id}/run", routine_run)
        .route("/api/routines/{id}/runs", routine_runs)
        .route("/api/inbox", inbox_list)
        .route("/api/inbox/{id}/resolve", inbox_resolve)
        .route("/api/inbox/brief", brief_get)
        .route("/api/inbox/brief", brief_put)
        .route("/api/ring/mail/messages", mail_list)
        .route("/api/ring/mail/messages/{id}", mail_show)
        .route("/api/ring/mail/messages/{id}/read", mail_read)
        .route("/api/ring/mail/accounts", mail_accounts)
        .route("/api/ring/mail/peers", mail_peers)
        .route("/api/ring/mail/test", mail_test)
        .route("/api/ring/contacts", contacts_list)
        .route("/api/ring/contacts", contacts_add)
        .route("/api/ring/contacts/{id}", contact_patch)
        .route("/api/ring/contacts/{id}", contact_delete)
        .route("/api/memory", memory_list)
        .route("/api/memory/journal", memory_journal)
        .route("/api/memory/undo/{id}", memory_undo)
}

#[derive(Parser)]
enum TestCli {
    Routines(RoutinesCliArgs),
    Inbox(InboxCliArgs),
    Mail(MailCliArgs),
    Contacts(ContactsCliArgs),
    Memory(MemoryCliArgs),
}

fn parse_routines(url: &str, args: &[&str]) -> RoutinesCliArgs {
    let mut argv: Vec<&str> = vec!["sovereign", "routines", "--url", url, "--token", "tok-test"];
    argv.extend_from_slice(args);
    match TestCli::try_parse_from(argv).unwrap() {
        TestCli::Routines(args) => args,
        _ => panic!("expected routines subcommand"),
    }
}

fn parse_inbox(url: &str, args: &[&str]) -> InboxCliArgs {
    let mut argv: Vec<&str> = vec!["sovereign", "inbox", "--url", url, "--token", "tok-test"];
    argv.extend_from_slice(args);
    match TestCli::try_parse_from(argv).unwrap() {
        TestCli::Inbox(args) => args,
        _ => panic!("expected inbox subcommand"),
    }
}

fn parse_mail(url: &str, args: &[&str]) -> MailCliArgs {
    let mut argv: Vec<&str> = vec!["sovereign", "mail", "--url", url, "--token", "tok-test"];
    argv.extend_from_slice(args);
    match TestCli::try_parse_from(argv).unwrap() {
        TestCli::Mail(args) => args,
        _ => panic!("expected mail subcommand"),
    }
}

fn parse_contacts(url: &str, args: &[&str]) -> ContactsCliArgs {
    let mut argv: Vec<&str> = vec!["sovereign", "contacts", "--url", url, "--token", "tok-test"];
    argv.extend_from_slice(args);
    match TestCli::try_parse_from(argv).unwrap() {
        TestCli::Contacts(args) => args,
        _ => panic!("expected contacts subcommand"),
    }
}

fn parse_memory(url: &str, args: &[&str]) -> MemoryCliArgs {
    let mut argv: Vec<&str> = vec!["sovereign", "memory", "--url", url, "--token", "tok-test"];
    argv.extend_from_slice(args);
    match TestCli::try_parse_from(argv).unwrap() {
        TestCli::Memory(args) => args,
        _ => panic!("expected memory subcommand"),
    }
}

fn caps(stdin_tty: bool) -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty,
        stdout_tty: false,
        stderr_tty: false,
        color: false,
        unicode: false,
    }
}

fn find_record(records: &[Value], method: &str, route: &str) -> Option<Value> {
    records
        .iter()
        .find(|record| record["method"] == method && record["route"] == route)
        .cloned()
}

fn strict_inbox_item() -> Value {
    json!({
        "item_id": "inb_strict",
        "tab": "needs_you",
        "source": "run",
        "title": "Send email",
        "summary": "Review pending email action for email_send.",
        "ref_json": {
            "approval_id": "apr_1",
            "tier": "strict",
            "tool": "email_send",
            "preview": { "kind": "email" },
        },
        "created_at": "2026-12-25T10:00:00Z",
    })
}

fn safe_inbox_item() -> Value {
    json!({
        "item_id": "inb_safe",
        "tab": "needs_you",
        "source": "run",
        "title": "Read file",
        "summary": "Read a file",
        "ref_json": {
            "approval_id": "apr_2",
            "tier": "safe",
            "tool": "read_document",
            "preview": { "reason": "t" },
        },
        "created_at": "2026-12-25T10:00:00Z",
    })
}

#[test]
fn clap_routines_parse_subcommands_and_common_flags() {
    let args = parse_routines(
        "http://127.0.0.1:7341",
        &[
            "list",
            "--bot",
            "lead",
            "--json",
            "--no-color",
            "--ascii",
            "--port",
            "7341",
            "--connect-only",
        ],
    );
    assert!(
        matches!(&args.command, RoutinesCommand::List { bot } if bot.as_deref() == Some("lead"))
    );
    assert!(args.json);
    assert!(args.no_color);
    assert!(args.ascii);
    assert!(args.connect_only);
    assert_eq!(args.port, Some(7341));
    assert_eq!(args.url.as_deref(), Some("http://127.0.0.1:7341"));
    assert_eq!(args.token.as_deref(), Some("tok-test"));

    let args = parse_routines("http://127.0.0.1:1", &["create", "--file", "routine.json"]);
    assert!(
        matches!(&args.command, RoutinesCommand::Create { file } if file.as_path() == StdPath::new("routine.json"))
    );

    let args = parse_routines(
        "http://127.0.0.1:1",
        &["patch", "rt_1", "--file", "patch.json"],
    );
    assert!(
        matches!(&args.command, RoutinesCommand::Patch { id, file } if id == "rt_1" && file.as_path() == StdPath::new("patch.json"))
    );

    let args = parse_routines("http://127.0.0.1:1", &["delete", "rt_1"]);
    assert!(matches!(&args.command, RoutinesCommand::Delete { id } if id == "rt_1"));

    let args = parse_routines("http://127.0.0.1:1", &["run", "rt_1"]);
    assert!(matches!(&args.command, RoutinesCommand::Run { id } if id == "rt_1"));

    let args = parse_routines("http://127.0.0.1:1", &["runs", "rt_1"]);
    assert!(
        matches!(&args.command, RoutinesCommand::Runs { id, limit } if id == "rt_1" && *limit == 20)
    );

    let args = parse_routines("http://127.0.0.1:1", &["runs", "rt_1", "--limit", "5"]);
    assert!(matches!(&args.command, RoutinesCommand::Runs { limit, .. } if *limit == 5));
}

#[test]
fn clap_inbox_resolve_requires_exactly_one_choice() {
    let args = parse_inbox("http://127.0.0.1:1", &["resolve", "inb_1", "--allow"]);
    assert!(
        matches!(&args.command, InboxCommand::Resolve { id, allow, deny } if id == "inb_1" && *allow && !*deny)
    );

    let args = parse_inbox("http://127.0.0.1:1", &["resolve", "inb_1", "--deny"]);
    assert!(matches!(&args.command, InboxCommand::Resolve { allow, deny, .. } if !*allow && *deny));

    let both = TestCli::try_parse_from([
        "sovereign",
        "inbox",
        "resolve",
        "inb_1",
        "--allow",
        "--deny",
    ]);
    assert!(both.is_err(), "both --allow and --deny must be rejected");

    let neither = TestCli::try_parse_from(["sovereign", "inbox", "resolve", "inb_1"]);
    assert!(neither.is_err(), "missing --allow/--deny must be rejected");

    let args = parse_inbox(
        "http://127.0.0.1:1",
        &["list", "--tab", "needs_you", "--limit", "3"],
    );
    assert!(
        matches!(&args.command, InboxCommand::List { tab, limit } if tab.as_deref() == Some("needs_you") && *limit == 3)
    );

    let args = parse_inbox("http://127.0.0.1:1", &["brief-get"]);
    assert!(matches!(&args.command, InboxCommand::BriefGet { date } if date.is_none()));

    let args = parse_inbox("http://127.0.0.1:1", &["brief-get", "--date", "2026-01-02"]);
    assert!(
        matches!(&args.command, InboxCommand::BriefGet { date } if date.as_deref() == Some("2026-01-02"))
    );

    let args = parse_inbox(
        "http://127.0.0.1:1",
        &["brief-save", "2026-01-02", "--file", "brief.json"],
    );
    assert!(
        matches!(&args.command, InboxCommand::BriefSave { date, file } if date == "2026-01-02" && file.as_path() == StdPath::new("brief.json"))
    );
}

#[test]
fn clap_mail_contacts_memory_parse() {
    let args = parse_mail("http://127.0.0.1:1", &["list"]);
    assert!(matches!(&args.command, MailCommand::List { limit } if *limit == 20));

    let args = parse_mail("http://127.0.0.1:1", &["show", "lm_1"]);
    assert!(matches!(&args.command, MailCommand::Show { id } if id == "lm_1"));

    let args = parse_mail("http://127.0.0.1:1", &["read", "lm_1"]);
    assert!(matches!(&args.command, MailCommand::Read { id } if id == "lm_1"));

    let args = parse_mail("http://127.0.0.1:1", &["accounts"]);
    assert!(matches!(&args.command, MailCommand::Accounts));

    let args = parse_mail("http://127.0.0.1:1", &["peers"]);
    assert!(matches!(&args.command, MailCommand::Peers));

    let args = parse_mail("http://127.0.0.1:1", &["test"]);
    assert!(matches!(&args.command, MailCommand::Test));

    let args = parse_contacts("http://127.0.0.1:1", &["list", "--q", "ali"]);
    assert!(matches!(&args.command, ContactsCommand::List { q } if q.as_deref() == Some("ali")));

    let args = parse_contacts("http://127.0.0.1:1", &["add", "--file", "contact.json"]);
    assert!(
        matches!(&args.command, ContactsCommand::Add { file } if file.as_path() == StdPath::new("contact.json"))
    );

    let args = parse_contacts(
        "http://127.0.0.1:1",
        &["patch", "42", "--file", "patch.json"],
    );
    assert!(matches!(&args.command, ContactsCommand::Patch { id, .. } if *id == 42));

    let args = parse_contacts("http://127.0.0.1:1", &["delete", "42"]);
    assert!(matches!(&args.command, ContactsCommand::Delete { id } if *id == 42));

    let bad = TestCli::try_parse_from([
        "sovereign",
        "contacts",
        "patch",
        "not-a-number",
        "--file",
        "x.json",
    ]);
    assert!(bad.is_err(), "contact id must be numeric");

    let args = parse_memory("http://127.0.0.1:1", &["list"]);
    assert!(matches!(&args.command, MemoryCommand::List));

    let args = parse_memory("http://127.0.0.1:1", &["journal"]);
    assert!(matches!(&args.command, MemoryCommand::Journal { limit } if *limit == 20));

    let args = parse_memory("http://127.0.0.1:1", &["journal", "--limit", "7"]);
    assert!(matches!(&args.command, MemoryCommand::Journal { limit } if *limit == 7));

    let args = parse_memory("http://127.0.0.1:1", &["undo", "mj_1"]);
    assert!(matches!(&args.command, MemoryCommand::Undo { journal_id } if journal_id == "mj_1"));
}

#[test]
fn inbox_gate_helpers_and_date_validation() {
    let strict = strict_inbox_item();
    let safe = safe_inbox_item();
    assert!(inbox_item_is_strict(&strict));
    assert!(!inbox_item_is_strict(&safe));
    assert!(inbox_item_is_strict(&json!({
        "ref_json": { "preview": { "kind": "email" } }
    })));
    assert!(inbox_item_is_strict(&json!({
        "summary": "Review pending email action for email_send."
    })));

    assert_eq!(
        inbox_allow_decision(false, Some(&strict)),
        InboxAllowDecision::DenyNoTty
    );
    assert_eq!(
        inbox_allow_decision(true, Some(&strict)),
        InboxAllowDecision::RequireSend
    );
    assert_eq!(
        inbox_allow_decision(false, Some(&safe)),
        InboxAllowDecision::Allowed
    );
    assert_eq!(
        inbox_allow_decision(true, Some(&safe)),
        InboxAllowDecision::Allowed
    );
    assert_eq!(
        inbox_allow_decision(false, None),
        InboxAllowDecision::DenyNoTty
    );
    assert_eq!(
        inbox_allow_decision(true, None),
        InboxAllowDecision::RequireSend
    );

    assert!(confirmation_is_send("send"));
    assert!(confirmation_is_send("  send\n"));
    assert!(!confirmation_is_send("Send"));
    assert!(!confirmation_is_send("send now"));
    assert!(!confirmation_is_send(""));

    assert!(is_valid_brief_date("2024-02-29"));
    assert!(!is_valid_brief_date("2026-02-29"));
    assert!(!is_valid_brief_date("2026-13-01"));
    assert!(!is_valid_brief_date("2026-1-01"));
    assert!(!is_valid_brief_date("20260101"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routines_mock_round_trips() {
    let env = TempEnv::new("routines-roundtrip");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(mock_app(Arc::clone(&records), vec![]), records).await;

    let create_file = env.write_json(
        "routine-create.json",
        &json!({
            "bot_id": "lead",
            "title_sentence": "Morning checks",
            "trigger_kind": "schedule",
            "schedule": "0 9 * * *",
            "recipe_id": "freeform",
        }),
    );
    let patch_file = env.write_json(
        "routine-patch.json",
        &json!({ "schedule": "30 9 * * *", "enabled": true }),
    );
    let create_arg = create_file.to_string_lossy().into_owned();
    let patch_arg = patch_file.to_string_lossy().into_owned();

    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["list", "--bot", "lead"]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["create", "--file", &create_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["patch", "rt_1", "--file", &patch_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_routines_cli(&env.cfg, parse_routines(&srv.url, &["delete", "rt_1"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_routines_cli(&env.cfg, parse_routines(&srv.url, &["run", "rt_1"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["runs", "rt_1", "--limit", "5"]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let recorded = srv.recorded();
    assert_eq!(recorded.len(), 6, "records: {recorded:?}");
    let list = find_record(&recorded, "GET", "/api/routines").unwrap();
    assert_eq!(list["query"]["bot_id"], "lead");
    let create = find_record(&recorded, "POST", "/api/routines").unwrap();
    assert_eq!(create["body"]["bot_id"], "lead");
    assert_eq!(create["body"]["title_sentence"], "Morning checks");
    let patch = find_record(&recorded, "PATCH", "/api/routines/{id}").unwrap();
    assert_eq!(patch["id"], "rt_1");
    assert_eq!(patch["body"]["schedule"], "30 9 * * *");
    assert_eq!(patch["body"]["enabled"], true);
    let delete = find_record(&recorded, "DELETE", "/api/routines/{id}").unwrap();
    assert_eq!(delete["id"], "rt_1");
    let run = find_record(&recorded, "POST", "/api/routines/{id}/run").unwrap();
    assert_eq!(run["id"], "rt_1");
    let runs = find_record(&recorded, "GET", "/api/routines/{id}/runs").unwrap();
    assert_eq!(runs["query"]["limit"], "5");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_mock_list_and_brief_round_trips() {
    let env = TempEnv::new("inbox-roundtrip");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(
        mock_app(Arc::clone(&records), vec![safe_inbox_item()]),
        records,
    )
    .await;

    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(&srv.url, &["list", "--tab", "needs_you", "--limit", "3"]),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(&srv.url, &["brief-get", "--date", "2026-01-02"]),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let brief_file = env.write_json("brief.json", &json!({ "summary": "Edited brief" }));
    let brief_arg = brief_file.to_string_lossy().into_owned();
    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(
            &srv.url,
            &["brief-save", "2026-01-02", "--file", &brief_arg],
        ),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let recorded = srv.recorded();
    let list = find_record(&recorded, "GET", "/api/inbox").unwrap();
    assert_eq!(list["query"]["tab"], "needs_you");
    assert_eq!(list["query"]["limit"], "3");
    let brief_get = find_record(&recorded, "GET", "/api/inbox/brief").unwrap();
    assert_eq!(brief_get["query"]["date"], "2026-01-02");
    let brief_put = find_record(&recorded, "PUT", "/api/inbox/brief").unwrap();
    assert_eq!(brief_put["body"]["date"], "2026-01-02");
    assert_eq!(brief_put["body"]["sections"]["summary"], "Edited brief");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_mock_round_trips() {
    let env = TempEnv::new("mail-roundtrip");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(mock_app(Arc::clone(&records), vec![]), records).await;

    for argv in [
        vec!["list"],
        vec!["show", "lm_1"],
        vec!["read", "lm_1"],
        vec!["accounts"],
        vec!["peers"],
        vec!["test"],
    ] {
        let code = run_mail_cli(&env.cfg, parse_mail(&srv.url, &argv)).await;
        assert_eq!(code, ExitCode::SUCCESS, "argv: {argv:?}");
    }

    let recorded = srv.recorded();
    assert_eq!(recorded.len(), 6, "records: {recorded:?}");
    let list = find_record(&recorded, "GET", "/api/ring/mail/messages").unwrap();
    assert_eq!(list["query"]["limit"], "20");
    let show = find_record(&recorded, "GET", "/api/ring/mail/messages/{id}").unwrap();
    assert_eq!(show["id"], "lm_1");
    let read = find_record(&recorded, "POST", "/api/ring/mail/messages/{id}/read").unwrap();
    assert_eq!(read["id"], "lm_1");
    assert!(find_record(&recorded, "GET", "/api/ring/mail/accounts").is_some());
    assert!(find_record(&recorded, "GET", "/api/ring/mail/peers").is_some());
    let test = find_record(&recorded, "POST", "/api/ring/mail/test").unwrap();
    assert_eq!(test["body"], json!({}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contacts_mock_round_trips() {
    let env = TempEnv::new("contacts-roundtrip");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(mock_app(Arc::clone(&records), vec![]), records).await;

    let add_file = env.write_json(
        "contact-add.json",
        &json!({
            "name": "Priya Nair",
            "email": "priya@example.local",
            "role": "supervisor",
        }),
    );
    let patch_file = env.write_json("contact-patch.json", &json!({ "role": "lead" }));
    let add_arg = add_file.to_string_lossy().into_owned();
    let patch_arg = patch_file.to_string_lossy().into_owned();

    let code = run_contacts_cli(&env.cfg, parse_contacts(&srv.url, &["list", "--q", "ali"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_contacts_cli(
        &env.cfg,
        parse_contacts(&srv.url, &["add", "--file", &add_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_contacts_cli(
        &env.cfg,
        parse_contacts(&srv.url, &["patch", "42", "--file", &patch_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_contacts_cli(&env.cfg, parse_contacts(&srv.url, &["delete", "42"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let recorded = srv.recorded();
    let list = find_record(&recorded, "GET", "/api/ring/contacts").unwrap();
    assert_eq!(list["query"]["q"], "ali");
    let add = find_record(&recorded, "POST", "/api/ring/contacts").unwrap();
    assert_eq!(add["body"]["email"], "priya@example.local");
    let patch = find_record(&recorded, "PATCH", "/api/ring/contacts/{id}").unwrap();
    assert_eq!(patch["id"], 42);
    assert_eq!(patch["body"], json!({ "role": "lead" }));
    let delete = find_record(&recorded, "DELETE", "/api/ring/contacts/{id}").unwrap();
    assert_eq!(delete["id"], 42);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_mock_round_trips() {
    let env = TempEnv::new("memory-roundtrip");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(mock_app(Arc::clone(&records), vec![]), records).await;

    let code = run_memory_cli(&env.cfg, parse_memory(&srv.url, &["list"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_memory_cli(
        &env.cfg,
        parse_memory(&srv.url, &["journal", "--limit", "7"]),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let code = run_memory_cli(&env.cfg, parse_memory(&srv.url, &["undo", "mj_1"])).await;
    assert_eq!(code, ExitCode::SUCCESS);

    let recorded = srv.recorded();
    assert_eq!(recorded.len(), 3, "records: {recorded:?}");
    assert!(find_record(&recorded, "GET", "/api/memory").is_some());
    let journal = find_record(&recorded, "GET", "/api/memory/journal").unwrap();
    assert_eq!(journal["query"]["limit"], "7");
    let undo = find_record(&recorded, "POST", "/api/memory/undo/{id}").unwrap();
    assert_eq!(undo["id"], "mj_1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_inbox_allow_non_tty_fails_closed_exit3_without_posting() {
    let env = TempEnv::new("inbox-strict-nontty");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(
        mock_app(Arc::clone(&records), vec![strict_inbox_item()]),
        records,
    )
    .await;

    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(&srv.url, &["resolve", "inb_strict", "--allow"]),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::from(3));

    let recorded = srv.recorded();
    assert_eq!(
        recorded.len(),
        1,
        "only the inbox list lookup may run: {recorded:?}"
    );
    assert_eq!(recorded[0]["method"], "GET");
    assert_eq!(recorded[0]["route"], "/api/inbox");
    assert!(
        find_record(&recorded, "POST", "/api/inbox/{id}/resolve").is_none(),
        "strict non-TTY allow must not post a resolve: {recorded:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_inbox_tty_requires_exact_send() {
    // Wrong confirmation word: fail closed, nothing posted.
    {
        let records: Records = Arc::new(Mutex::new(Vec::new()));
        let srv = MockServer::spawn(
            mock_app(Arc::clone(&records), vec![strict_inbox_item()]),
            records,
        )
        .await;
        let client = DaemonClient::new(srv.url.clone(), "tok-test").unwrap();
        let result =
            execute_inbox_resolve(&client, "inb_strict", true, true, || "Send".to_owned()).await;
        assert!(
            matches!(result, Err(WorkspaceCliError::Partial { .. })),
            "wrong confirmation must be Partial, got {result:?}"
        );
        let recorded = srv.recorded();
        assert!(
            find_record(&recorded, "POST", "/api/inbox/{id}/resolve").is_none(),
            "records: {recorded:?}"
        );
    }

    // Exact confirmation word: posts approve_once.
    {
        let records: Records = Arc::new(Mutex::new(Vec::new()));
        let srv = MockServer::spawn(
            mock_app(Arc::clone(&records), vec![strict_inbox_item()]),
            records,
        )
        .await;
        let client = DaemonClient::new(srv.url.clone(), "tok-test").unwrap();
        let value = execute_inbox_resolve(&client, "inb_strict", true, true, || "send".to_owned())
            .await
            .unwrap();
        assert_eq!(value["card_status"], "resolved");
        let recorded = srv.recorded();
        let resolve = find_record(&recorded, "POST", "/api/inbox/{id}/resolve").unwrap();
        assert_eq!(resolve["id"], "inb_strict");
        assert_eq!(resolve["body"]["action"], "approve_once");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_deny_non_tty_posts_deny_without_prompting() {
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(
        mock_app(Arc::clone(&records), vec![strict_inbox_item()]),
        records,
    )
    .await;
    let client = DaemonClient::new(srv.url.clone(), "tok-test").unwrap();
    let value = execute_inbox_resolve(&client, "inb_strict", false, false, || {
        panic!("deny must not prompt for send confirmation")
    })
    .await
    .unwrap();
    assert_eq!(value["card_status"], "denied");
    let recorded = srv.recorded();
    assert_eq!(recorded.len(), 1, "deny posts directly: {recorded:?}");
    let resolve = find_record(&recorded, "POST", "/api/inbox/{id}/resolve").unwrap();
    assert_eq!(resolve["body"]["action"], "deny");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_strict_inbox_allow_non_tty_posts_approve_once() {
    let env = TempEnv::new("inbox-safe-allow");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(
        mock_app(Arc::clone(&records), vec![safe_inbox_item()]),
        records,
    )
    .await;

    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(&srv.url, &["resolve", "inb_safe", "--allow"]),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);

    let recorded = srv.recorded();
    let resolve = find_record(&recorded, "POST", "/api/inbox/{id}/resolve").unwrap();
    assert_eq!(resolve["body"]["action"], "approve_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_input_errors_exit2_without_requests() {
    let env = TempEnv::new("file-errors");
    let records: Records = Arc::new(Mutex::new(Vec::new()));
    let srv = MockServer::spawn(mock_app(Arc::clone(&records), vec![]), records).await;

    let missing = env.root.join("missing.json");
    let missing_arg = missing.to_string_lossy().into_owned();
    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["create", "--file", &missing_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::from(2));

    let bad = env.root.join("bad.json");
    fs::write(&bad, "{not json").unwrap();
    let bad_arg = bad.to_string_lossy().into_owned();
    let code = run_routines_cli(
        &env.cfg,
        parse_routines(&srv.url, &["create", "--file", &bad_arg]),
    )
    .await;
    assert_eq!(code, ExitCode::from(2));

    let sections = env.write_json("sections-array.json", &json!(["not", "object"]));
    let sections_arg = sections.to_string_lossy().into_owned();
    let code = run_inbox_cli_with_caps(
        &env.cfg,
        parse_inbox(
            &srv.url,
            &["brief-save", "2026-01-02", "--file", &sections_arg],
        ),
        &caps(false),
    )
    .await;
    assert_eq!(code, ExitCode::from(2));

    assert!(
        srv.recorded().is_empty(),
        "file errors must not reach the daemon: {:?}",
        srv.recorded()
    );
}

#[test]
fn human_formatters_sanitize_untrusted_strings() {
    let evil = "ok\u{1b}[31mRED\u{1b}[0m\u{1b}]8;;https://evil.invalid\u{07}LINK\u{202e}txt.exe\nsecond\tline";
    let clean_caps = caps(false);

    let routine = json!({
        "id": "rt_1",
        "bot_id": "lead",
        "title_sentence": evil,
        "schedule": "0 9 * * *",
        "enabled": true,
    });
    let out = format_routines_human(&[routine], &clean_caps);
    assert_sanitized(&out);
    assert!(out.contains("okREDLINKtxt.exe second line"), "out:\n{out}");

    let run = json!({
        "id": "rt_run_1",
        "status": "completed",
        "triggered_at": "2026-12-25T09:00:00Z",
        "summary": evil,
    });
    let out = format_routine_runs_human(&[run], &clean_caps);
    assert_sanitized(&out);

    let inbox = json!({
        "items": [{
            "item_id": "inb_1",
            "tab": "needs_you",
            "title": evil,
            "summary": evil,
            "ref_json": { "tier": "strict", "tool": "email_send" },
        }],
        "counts": { "needs_you": 1, "fyi": 0, "done": 0 },
    });
    let out = format_inbox_human(&inbox, &clean_caps);
    assert_sanitized(&out);
    assert!(out.contains("[strict]"), "out:\n{out}");

    let mail = json!({
        "reader": "none",
        "messages": [{
            "id": "lm_1",
            "from_address": "sender@example.local",
            "subject": evil,
            "snippet": evil,
            "unread": true,
            "folder": "inbox",
            "sent_at": "2026-12-25T10:00:00Z",
        }],
    });
    let out = format_mail_messages_human(&mail, &clean_caps);
    assert_sanitized(&out);

    let detail = json!({
        "message": {
            "id": "lm_1",
            "subject": "Hello",
            "body_text": evil,
            "attachments": [{ "name": evil, "size": 3 }],
        },
    });
    let out = format_mail_message_human(&detail, &clean_caps);
    assert_sanitized(&out);
    assert!(
        out.contains("okREDLINKtxt.exe\nsecond  line"),
        "multiline body must survive sanitized:\n{out}"
    );

    let account = json!({
        "user_id": "usr_1",
        "email_address": evil,
        "display_name": evil,
        "enabled": true,
        "has_password": true,
    });
    let out = format_mail_accounts_human(&[account], &clean_caps);
    assert_sanitized(&out);

    let peer = json!({
        "id": "peer_1",
        "name": evil,
        "host": "mail.example.local",
        "port": 587,
        "enabled": true,
    });
    let out = format_mail_peers_human(&[peer], &clean_caps);
    assert_sanitized(&out);

    let contact = json!({
        "id": 42,
        "name": evil,
        "email": "priya@example.local",
        "role": evil,
    });
    let out = format_contacts_human(&[contact], &clean_caps);
    assert_sanitized(&out);

    let memory = json!({
        "items": [{
            "id": 1,
            "kind": "fact",
            "key": "project",
            "value": evil,
        }],
    });
    let out = format_memory_human(&memory, &clean_caps);
    assert_sanitized(&out);

    let journal = json!({
        "journal_id": "mj_1",
        "action": "upsert",
        "summary": evil,
    });
    let out = format_memory_journal_human(&[journal], &clean_caps);
    assert_sanitized(&out);

    let color_caps = TerminalCapabilities {
        stdin_tty: false,
        stdout_tty: true,
        stderr_tty: false,
        color: true,
        unicode: true,
    };
    let colored = format_routines_human(
        &[json!({"id": "rt_1", "title_sentence": evil, "enabled": true})],
        &color_caps,
    );
    assert!(
        colored.contains('\u{1b}'),
        "color caps should paint headings: {colored:?}"
    );
    assert!(!colored.contains("evil.invalid"), "colored: {colored:?}");
    assert!(!colored.contains('\u{202e}'), "colored: {colored:?}");
}

fn assert_sanitized(out: &str) {
    assert!(!out.contains('\u{1b}'), "ESC leaked: {out:?}");
    assert!(!out.contains('\u{009b}'), "C1 CSI leaked: {out:?}");
    assert!(!out.contains('\u{07}'), "BEL leaked: {out:?}");
    assert!(!out.contains('\u{202e}'), "bidi RLO leaked: {out:?}");
    assert!(!out.contains('\u{061c}'), "bidi ALM leaked: {out:?}");
    assert!(!out.contains("evil.invalid"), "OSC payload leaked: {out:?}");
    assert!(out.is_ascii(), "ascii caps output must be ASCII: {out:?}");
}
