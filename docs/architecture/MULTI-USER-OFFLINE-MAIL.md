# Architecture & Implementation Plan: Multi-User Mailbox Isolation & Offline LAN Mail

**Council Outcome:** Unanimous 6/6 consensus (`p1, p2, p4, p5, p6, p7`) on **Baseline `40df099`**
**Branch:** `feat/multi-user-offline-mail`
**Mode Selected:** **Option C — Hybrid Sovereign Architecture (Per-User SQLite Store + Signed Peer Relay + Outbound TLS SMTP; Zero New Crates)**

---

## 1. Root Cause Analysis (Why Mixed Inboxes Happened)

Today every mail operation collapses into one global identity and one shared catch-all inbox:
1. **Single Global Identity & Secret:** `[ring.mail]` (`crates/sovereign/src/config.rs:148-169, 1144-1202`) defines a single scalar `from_address` (`ring@plant.local`), `smtp_username`, and one DPAPI-sealed file `ring-mail.secret` (`crates/sovereign-safety/src/key_protect.rs:137-143`) wired into global singletons (`crates/sovereign/src/services.rs:834-868`).
2. **Identity-Free Traits:** `MailTransport` and `MailReader` (`crates/sovereign-agent/src/ring/mail.rs:102-116`) accept no caller identity; `MailSearchQuery` has no recipient/owner scoping.
3. **Mailpit Catch-All Exposure:** `MailpitReader::search` (`crates/sovereign/src/ring_mail.rs:546-611`) queries `127.0.0.1:8025/api/v1/messages` globally; Mailpit has no accounts or ACLs.
4. **Loopback Lockdown & Blind Netmon Violation:** `resolve_loopback_addrs` (`ring_mail.rs:41-85`) and `config.rs:1171-1201` forbid any non-loopback host, and `sovereign-netmon` (`crates/sovereign-netmon/src/lib.rs:130-132`) marks all non-loopback remote sockets as `NetStatus::Violation`.
5. **Missing Per-User Mail & Contacts UI:** Contacts (`ring_contacts`, `store.rs:89-100`) and `ring_users` (`users.rs:10-20`) already isolate by `caller.user_id`, yet `web-gui` has no dedicated in-app `#/mail` view or Contacts CRUD (`inbox_url` pointed outside to `:8025`).

---

## 2. Settled Council Decisions (6/6 Unanimous)

### ISSUE-0: Core Per-User Partitioning & ACLs
- **Default `reader = "local"`:** Backed by per-user SQLite tables in `ring.sqlite`. Every message belongs strictly to `owner_user_id`.
- **Caller-Scoped Traits:** Every `MailTransport` (`send`, `check_credentials`) and `MailReader` (`search`, `read`) method requires `&MailCaller { user_id, is_admin }` (`sovereign-agent`). Store methods reject empty `user_id`.
- **Server-Derived `From`:** `From` is resolved exclusively from `ring_mail_accounts` via `caller.user_id`. Tool/request `From` mismatch returns `PolicyDenied` (never silently overwritten). `owner_user_id`, `From`, recipient policy, and `ring_users.enabled == 1` are re-verified after `send_delay_secs` before delivery/transmission (closes TOCTOU).
- **Admin Privacy Carve-Out:** Even `Caller::is_admin()` MUST NOT read other users' message bodies (`WHERE owner_user_id = ?caller.user_id` unconditionally in store queries; cross-user ID reads return `not_found`, never `forbidden`). Admin manages account provisioning, stats/counts, peers, CIDRs, and tests only.
- **No Catch-All:** Local addresses in `local_domains` lacking a `ring_mail_accounts` row reject fail-closed. Sending to self delivers once cleanly without duplicate rows. `MailpitReader` becomes an explicit legacy `reader = "mailpit"` dev/eval adapter (defense-in-depth recipient filtering, labeled demo-only, removed from default UX).

### ISSUE-1: Multi-PC Offline LAN Receive Path (`1A` — Peer Relay + Outbound SMTP)
- **Local Delivery (Same Daemon):** Inserting Sent copy (owner = sender) + Inbox copy (owner = recipient) directly in SQLite — zero network sockets.
- **MAOS-to-MAOS Offline LAN (`PC1 <-> PC2`):** Store-and-forward **HTTPS + JSON Peer Relay** (`POST /api/ring/mail/relay`) using existing `reqwest` + `axum` + `sovereign_safety::hmac_sha256` + `sha2` + `rusqlite`:
  - Signed canonical tuple `{key_id, daemon_id, author_user_id, from_addr, to_json, ts, nonce, body_hash, idempotency_key}` using per-peer 32-byte sealed secret.
  - Replay defense: `(key_id, nonce)` TTL/max-row bounded table + idempotency dedupe + timestamp skew audit warning (tolerating minor offline CMOS clock drift while bounded against stale replay).
  - Sender domain check: relayed mail cannot claim `local_domains` from an external peer (`From` domain must match peer's configured domain), and recipient must exist & be enabled in `ring_mail_accounts`.
  - Background/retry queue persists across daemon restarts (`ring_mail_relay_queue`) and re-validates recipient/owner/CIDR on every retry attempt.
- **Enterprise LAN SMTP Relay (Outbound):** Existing `lettre` (`tokio1-native-tls`) sends outbound over mandatory `starttls`/`tls` to admin-approved RFC1918/ULA CIDRs.
- **No IMAP Parser / Zero `Cargo.lock` Changes:** `reader = "imap"` remains disabled (`InvalidInput`) so zero hand-rolled RFC 3501 / MIME parser over attacker bytes enters the attack surface and `Cargo.lock` remains bit-for-bit untouched.

### ISSUE-2: `NetStatus::LanScoped` Amber Classification
- Add 3rd enum variant `NetStatus::LanScoped(Vec<SocketObservation>)` (`#[serde(tag = "status", content = "detail", rename_all = "snake_case")]`, wire tag `"lan_scoped"`).
- Precedence strictly: `Violation > LanScoped > Clean`. `MonitorError` never downgrades.
- `Clean` ("0 external") remains strictly loopback-only (`127.0.0.0/8`, `::1/128`, unspecified/unconnected).
- `SovereignNetMonitor` accepts explicit `Vec<LanMailTarget { cidr, ports }>` (default empty = byte-identical behavior today). Only sockets matching BOTH an approved CIDR and its pinned mail ports classify as `LanScoped`; any unapproved port (e.g., port 22) or IP on an approved subnet stays a hard red `Violation`.
- Handle IPv4-mapped IPv6 (`::ffff:a.b.c.d`) uniformly. Exhaustive `match` across `server.rs`, `ring_cli.rs`, `tui/*`, tests, and `web-gui` TS union (`"on-device · LAN (N)"` amber pill + peer list in ContextDrawer/MonitorView).

### ISSUE-3: Config Validation, DNS Pinning & TLS Security
- Promote `[ring.mail].allowed_host_cidrs` (default `["127.0.0.0/8", "::1/128"]`) as a **separate** allowlist from `[server].lan_allowed_cidrs`.
- Reject invalid CIDR sets atomically: disallow public ranges, `/0`..`< /16` (IPv4) or `< /48` (IPv6), link-local (`169.254.0.0/16`, `fe80::/10`), multicast, and IPv4-mapped circumvention. Only loopback, RFC1918 (`10/8`, `172.16/12`, `192.168/16`), and RFC4193 ULA (`fc00::/7`) are valid. Fix `config.rs` CIDR & loopback tests (`lan_allowed_cidrs_rejects_wildcard_zero_prefix`, `non_loopback_mail_host_is_always_rejected_even_with_tls`).
- Require `smtp_tls` (`starttls` | `tls`) whenever any resolved destination IP is non-loopback (`smtp_tls = "none"` loopback-only).
- Support `[ring.mail].ca_cert_path` PEM bundle loaded into both `lettre` (`TlsParameters::builder(host).add_root_certificate(Certificate::from_pem(..))`) and `reqwest` peer relay (`add_root_certificate`), while preserving hostname/SAN verification and per-send DNS resolution (`resolve_allowed` checks ALL A/AAAA records and connects to pinned IP). Fail closed on invalid PEM; assert zero `danger_accept_invalid_certs` / `accept_invalid` anywhere in `crates/` via CI test.

### ISSUE-4: Secrets, DPAPI Entropy & Industry-Neutral Defaults
- Store per-user mail credentials at `<data_dir>/secrets/mail/<sha256_hex(user_id)>.secret` (avoids NTFS `:` ADS & traversal risk on `local:*` IDs) with owner-only ACLs.
- Add `store_secret_scoped` / `load_secret_scoped` in `sovereign-safety` passing Windows DPAPI entropy (`sha256("maos-mail-v1:" + user_id)`), keeping legacy `MAGIC_SECRET_DPAPI_V1` readable for backwards compatibility. Document honestly that Windows DPAPI seals to the daemon OS account while cross-MAOS-user isolation is enforced by `Caller` ACLs.
- Replace `"plant.local"` / `"ring@plant.local"` defaults with `"maos.local"` / `"ring@maos.local"` cleanly across defaults, tools, UI placeholders, and tests (while allowing upgraded existing `sovereign.toml` files that explicitly specify domains to continue working).

### ISSUE-5: Minimal In-App UI & CLI Lifecycle
- **Web GUI (`web-gui/`, zero banned industry words, zero `#hex` colors in custom CSS):**
  - **`Mail` view (`#/mail`):** Caller's Inbox / Sent folders, clean body preview (strips `[EVIDENCE DATA]` framing safely), resolved `From:` / `To:` / trust badge, "Reply with Coworker" / "New message via Coworker" handoff (`#/ring`). Retires external `:8025` `inbox_url` links (`DoneCard` points `"View in Mail"` -> `#/mail`; legacy `"mailpit"` shows explicit `"Demo sink (legacy)"` note).
  - **`Contacts` CRUD (`#/contacts` + unified with Settings & `ApprovalCard`):** List, search, create, edit (`PATCH /api/ring/contacts/{id}`), delete over caller-scoped `/api/ring/contacts`.
  - **`Settings -> Mail & Members`:** Admin configures member mailboxes, LAN CIDRs, CA path, peers (`base_url`, domain, CIDR, key fingerprint/rotation), and runs SSRF-guarded `POST /api/ring/mail/test`. Includes scoped **Active Member** switcher in local demo mode swapping real `ring_users` bearer tokens in `sessionStorage` (never `?user_id=` params!) and clearing view state on switch.
  - **`ApprovalCard` (`EmailPreviewView`):** Prominently displays resolved server **`From:`** address.
- **CLI:** Extend `sovereign user add --email ...`, add `sovereign user mail-set`, `sovereign ring mail-password --user <id> [--stdin]`, and `sovereign ring mail-doctor [--user <id>]`.

### ISSUE-6: Prompt Injection & Rate/Quota Hardening
- Keep `MailPolicy::check` S4 controls untouched outbound; re-run RT07 header-injection and size/attachment bounds on inbound relay & local delivery.
- Wrap all read email messages unconditionally via `wrap_evidence` + `TaintSource::Email` (internal peers never elevate trust).
- Enforce per-user mailbox & relay queue caps so flooded peers or dead receivers cannot exhaust disk.
- Fix `ring_err_response` (`ring_api.rs:109`) so `"mail_policy"` maps to `403` / `422` cleanly rather than `500`.

---

## 3. Disjoint Parallel Implementation Plan (Worktrees on `feat/multi-user-offline-mail`)

### Wave 1 (Parallel Across 4 Independent Worktrees)
1. **`mail-netmon` (`p4` — Muse):** `crates/sovereign-types/src/lib.rs`, `crates/sovereign-netmon/src/{lib,windows,linux}.rs`
2. **`mail-store` (`p2` — OpenCode):** `crates/sovereign-safety/src/{lib,key_protect}.rs`, `crates/sovereign-agent/` (`mail.rs`, `store.rs`, `tools.rs`, `executor.rs`, agent tests)
3. **`mail-config` (`p7` — AGY):** `crates/sovereign/src/config.rs` (CIDR validator, `ca_cert_path`, `peers`, off-loopback TLS guard, `maos.local` defaults, config unit tests)
4. **`mail-ui` (`p5` — AGY):** `web-gui/` (`types.ts`, `ring/*`, `components/Header.tsx`, `ContextDrawer.tsx`, `ActivityBar.tsx`, `MonitorView.tsx`, `App.tsx`, `web-gui/tests/*`)

### Wave 2 (Merge Wave 1 -> Parallel Backend/CLI/Test Integration)
1. **`mail-transport` (`p2` — OpenCode):** `crates/sovereign/src/ring_mail.rs`, `crates/sovereign/src/services.rs`
2. **`mail-api` (`p4` — Muse):** `crates/sovereign/src/ring_api.rs`, `crates/sovereign/src/server.rs`
3. **`mail-cli-tests` (`p7` — AGY):** `crates/sovereign/src/ring_cli.rs`, `crates/sovereign/src/tui/{state,render}.rs`, `crates/sovereign/tests/{code_redteam,daemon_tests,ring_eval,ring_mail_backend_tests}.rs`
4. **`mail-ui-verify` (`p5` — AGY):** Final UI wiring checks + headless Chromium/Playwright screenshot & isolation verification across Priya vs Rahul demo mailboxes & Amber `LanScoped` badge states.
