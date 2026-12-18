# Wave 3 Independent Audit — Multi-User Offline Mail (Seat P2)

**Baseline:** `40df099` · **Audited HEAD:** `1d6fe2b` (`feat/mail-cli` tip at audit start; static inspection only — no `cargo` run per tasking, p4 owns Cargo gates)
**Scope inspected:** `git diff 40df099..HEAD` (54 files) across `crates/`, `web-gui/`, `docs/architecture/MULTI-USER-OFFLINE-MAIL.md`
**Verifier:** `scripts/verify-mail-ui.mjs` (Edge CDP, zero-dep house harness) + screenshots in `shots/` (gitignored by house rule `.gitignore:46`)

## Verdict summary

| # | Invariant | Verdict |
|---|-----------|---------|
| 1 | Admin-no-body-access | **PASS** |
| 2 | Server-derived `From` + post-delay TOCTOU re-check | **PASS with 1×P2 defect** (see D-1) |
| 3 | DNS-rebinding & CIDR bounds; TLS; zero dangerous-accept | **PASS** |
| 4 | DPAPI hashed filenames + scoped entropy; `Cargo.lock` untouched | **PASS** |
| 5 | Relay: enabled guard, peer CIDR, HMAC constant-time, nonce/skew, RT07, anti-spoof, evidence wrapping | **PASS** (1 wording deviation noted) |
| 6 | ISSUE-6 extras: `mail_policy`→403, quotas/caps | **PASS** |

No P0/P1 defects found. One P2 defect (D-1) and two observations (O-1, O-2) below. Nothing under `crates/` was modified by this audit.

---

## Invariant 1 — Admin-no-body-access: PASS

- Store layer is unconditionally owner-scoped: search `WHERE owner_user_id = ?1` (`crates/sovereign-agent/src/ring/store.rs:2858`), single-read `WHERE msg_id = ?1 AND owner_user_id = ?2` (`store.rs:2885`), mark-read same (`store.rs:2900`); counts likewise (`store.rs:2787,2834`). The only `is_admin` mentions in the store mail section are comments stating it never widens queries (`store.rs:2624`).
- REST layer mirrors it: core handlers take `&Caller` and query `caller.user_id` only — list (`crates/sovereign/src/ring_api.rs:2129`), detail via `store.get_mail_message(&caller.user_id, …)` (`ring_api.rs:2146-2151`) returning the store's `not_found` (404 via `ring_error_status`, `ring_api.rs:129-130`), mark-read (`ring_api.rs:2153-2162`). Header comment at `ring_api.rs:1953-1957` states the rule; `is_admin()` gates in this file (`ring_api.rs:2196,2232,2343,…`) guard only account/peer/test administration, never message reads.
- Admin account listing exposes metadata only (`mail_account_json`, `ring_api.rs:2052-2061` — `has_password` boolean, no secret, no bodies).
- `LocalMailboxBackend` (daemon hybrid reader path) delegates to the same owner-scoped store (`crates/sovereign/src/ring_mail.rs`, `HybridMailBackend` MailReader impl); `MailCaller.is_admin` is never consulted for access widening anywhere in the mail read path (grep: only credential-fallback and provisioning uses).

## Invariant 2 — Server-derived `From` + TOCTOU: PASS with D-1 (P2)

- Derivation is store-side and fail-closed: `derive_from_address` returns the account address when a binding exists, rejects explicit conflicts with `policy_denied`, rejects disabled accounts, and falls back to configured `from_address` only when no account row exists (`crates/sovereign-agent/src/ring/store.rs`, `derive_from_address`).
- Preview paths derive through the store (`crates/sovereign-agent/src/ring/tools.rs:2698` draft, `tools.rs:2816` send) — tool-supplied `From` never reaches policy check unvalidated.
- Post-delay re-verification exists in the send path: after `transition_queued_draft_to_sending`, the executor re-derives `From`/account state and re-checks recipient domains before dialing (`crates/sovereign-agent/src/ring/executor.rs:8664-8710`), aborting via `mark_draft_failed` on violation.
- Backend-level conflict rejection also fires at actual send (`LocalMailboxBackend` and `LettreTransport::resolve_username_password`, `crates/sovereign/src/ring_mail.rs`) — defense in depth.

**D-1 (P2, missing edge case):** the architecture (`MULTI-USER-OFFLINE-MAIL.md:25`) requires re-verifying `ring_users.enabled == 1` after `send_delay_secs`. The executor re-checks the *mail account* (`ring_mail_accounts.enabled`) but has no `ring_users` lookup — a user disabled mid-delay (window = `send_delay_secs`, default 10 s) still completes the send. Mitigating fact: enabled is checked at authentication (`crates/sovereign/src/server.rs:1289-1290`, `record.enabled`). Suggested fix for coordinator: thread a user-enabled callback into the executor (the relay receiver already does this correctly via `user_enabled`, `crates/sovereign/src/ring_mail_relay.rs:315`).

## Invariant 3 — DNS-rebinding, CIDR bounds, TLS: PASS

- Config validator rejects non-RFC1918-v4 / non-ULA-v6, link-local, multicast, public, wildcard, and mapped-CIDR circumvention; prefix floors `/16` (v4) and `/48` (v6) enforced (`crates/sovereign/src/config.rs:1232-1362`, tests at `config.rs:2022-2093`). `[ring.mail].allowed_host_cidrs` is separate from `[server].lan_allowed_cidrs` (`config.rs:98,631-641`).
- `smtp_tls="none"` refused off-loopback at parse time, including enabled non-loopback peers (`config.rs:1527-1529`), and again at runtime (`resolve_and_check_allowed`, `crates/sovereign/src/ring_mail.rs`, TLS-required check).
- Resolution is per-send, all A/AAAA answers checked, any out-of-CIDR answer rejects the whole resolution (`resolve_and_check_allowed` in `ring_mail.rs`); `mailpit_api` remains strictly loopback-pinned (`resolve_loopback_addrs`, pinned reqwest client).
- Dangerous TLS acceptance grep over `crates/**/src/**/*.rs`: **zero code hits** — the single textual match is a doc comment stating the prohibition (`ring_mail.rs:505` region).
- Netmon: `NetStatus::LanScoped` added with precedence `Violation > LanScoped > Clean` (`crates/sovereign-netmon/src/lib.rs:269-278`); classification requires BOTH CIDR membership and pinned mail ports (`classify_remote`, `lib.rs:255-264`; empty/invalid port lists rejected, `lib.rs:578-592`); default monitor (`new()`, no targets) is byte-identical legacy behavior (`lib.rs:33-46`).

## Invariant 4 — DPAPI secrets + lockfile: PASS

- Per-user secret paths are `<data_dir>/secrets/mail/<sha256_hex(user_id)>.secret` — raw `user_id` never appears (`crates/sovereign-safety/src/key_protect.rs:204`).
- Scoped sealing uses DPAPI entropy `sha256("maos-mail-v1:" + scope)` (`key_protect.rs:218,229,256`); legacy `MAGIC_SECRET_DPAPI_V1` blob format/entropy untouched (existing files still load via `load_secret`).
- `git diff --exit-code 40df099 HEAD -- Cargo.lock` → **0** (verified at audit start and end).

## Invariant 5 — Peer relay receiver: PASS (one wording deviation)

- `relay_enabled` guard first (`crates/sovereign/src/ring_mail_relay.rs:236-238`), size/recipient caps before hashing (`:243-248`), peer resolution + TCP source-IP CIDR membership (`:250-255`), scoped-secret load + HMAC-SHA256 verify in constant time (`:257-265`, `constant_time_eq32` at `:122`).
- Timestamp skew: `|now − ts| > 300s` rejects (`:267-276`, `RELAY_MAX_SKEW_SECS` at `:53`).
- RT07 sanitation on every delivery via `sanitize_or_validate_inbound_headers` (`:278-280`).
- Anti-spoofing: sender domain must equal the peer's declared domain and must not be a local domain (`:282-300`).
- Recipients resolved before any write; unknown/disabled local recipient rejects whole delivery (`:302-324`); nonce recorded *before* delivery with replay → 409 (`:326-337`), opportunistic prune (TTL 24 h, cap 100k rows, `:54-57`).
- Delivered mail is stored as ordinary messages; the read path wraps bodies in evidence framing with `TaintSource::Email` (`crates/sovereign-agent/src/ring/tools.rs:2504,2509`) — peer origin elevates nothing.

**O-1 (observation):** architecture §ISSUE-1 describes skew as an "audit warning tolerating minor drift"; the implementation hard-rejects at 300 s (`ring_mail_relay.rs:275`). The Wave-3 tasking invariant explicitly says "skew rejection", so this audit marks it PASS against tasking; flagging the doc drift for the coordinator to reconcile (either doc or a warn-band).

**O-2 (observation):** outbound envelope signing (`ring_mail.rs`, `build_envelope`/`post_envelope`, header `x-maos-signature`) vs receiver canonical-tuple verification (`ring_mail_relay.rs:99-140`) were unified in `8ddcef0`; static audit confirms shared field names and HMAC construction approach, but live PC1↔PC2 interop proof lives in p4's Cargo e2e gates (`ring_mail_e2e_tests.rs`, not run here per no-cargo tasking).

## ISSUE-6 extras: PASS

- `mail_policy` maps to 403 (not 500) in `ring_error_status` (`crates/sovereign/src/ring_api.rs:134`); `not_found`→404.
- Quotas: per-owner message/byte caps enforced in store insert; relay body/recipient caps at receiver (`ring_mail_relay.rs:243-248`); nonce table bounded by TTL + max-rows prune on every accepted delivery.

---

## Part 2 — Live Web-GUI verification (this audit)

Commands run from `C:\maos-sovereign` (2026-12-18):

| Gate | Result |
|------|--------|
| `node --test web-gui/tests/*.test.* web-gui/src/components/commandPaletteData.test.mjs web-gui/src/ring/notchModel.test.mjs` | **18 passed, 0 failed** (incl. scoped-switcher, EVIDENCE-strip, no-`:8025` destination, LanScoped formatting) |
| `npm --prefix web-gui run build` | **PASS** (6.27 s; chunk-size advisory only) |
| `pwsh -File scripts\check-industry-words.ps1` | **PASS** (exit 0) |
| `#hex` literals in `web-gui/src/ring/mail.css` (only new CSS in range) | **NONE** |
| `node scripts/verify-mail-ui.mjs` (Edge CDP + token-keyed mock API) | **PASS** — 3 consecutive runs, exit 0, 0 console/page errors |

`verify-mail-ui.mjs` proves with a Bearer-token-keyed mock API: Priya's pill/inbox render only her mail; the Settings demo switcher swaps the session token to Rahul (URL carries no `user_id=`/token), after which only Rahul's subjects render and Priya's row ids are absent; the reader strips EVIDENCE fences while keeping prose; no `:8025` string exists in the DOM; Contacts add→edit→delete succeeds; Settings shows member mailboxes + LAN peers + CA/CIDRs and `Test mail server` passes; Monitor + header badge show amber `on-device · LAN (1)` / `APPROVED LAN` (never green `0 external`); no horizontal overflow at 1440×900 on any captured page.

Screenshots (`docs/qa/mail-isolation/shots/`, gitignored by house rule):
`mail-priya-inbox.png`, `mail-priya-vs-rahul-inbox.png` (+`-dark`, `-light`), `contacts-crud.png`, `settings-mail-members.png`, `netmon-lan-scoped.png` (+`-dark`, `-light`). Light/dark pairs visually verified distinct and correctly themed.

## Defects filed

- **D-1 (P2):** `ring_users.enabled` not re-verified post-delay in `crates/sovereign-agent/src/ring/executor.rs:8668-8710` (auth-time check exists at `crates/sovereign/src/server.rs:1289-1290`). Recommend threading the receiver's `user_enabled` pattern into the executor send path.
- **O-1:** skew behavior (hard 300 s reject) vs architecture wording (audit-warn tolerance) — reconcile doc or code.
- **O-2:** PC1↔PC2 relay interop proof deferred to p4 Cargo e2e gates (static audit only here).

## Files written by this audit (uncommitted, per tasking)

- `scripts/verify-mail-ui.mjs`
- `docs/qa/mail-isolation/AUDIT.md` (this file)
- `docs/qa/mail-isolation/shots/*.png` (9 screenshots, gitignored)
