use crate::config::{IpCidr, RingMailConfig};
use lettre::message::{header::ContentType, Attachment, Mailbox, Message, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde::Deserialize;
use sovereign_agent::ring::{
    extract_bare_email_from_header, now_utc_rfc3339, parse_strict_email_address,
    verify_and_read_attachment_bytes, LocalMailboxBackend, MailAccountRow, MailAttachmentInfo,
    MailCaller, MailFuture, MailMessage, MailReader, MailSearchItem,
    MailSearchQuery, MailTransport, OutgoingMail, RingError, RingResult, RingStore,
};
use sovereign_llm::{ChildProcessGuard, ShaCacheStore};
use sovereign_safety::{
    default_mail_secret_path, default_user_mail_secret_path, load_secret, load_secret_scoped,
};
use std::fs::OpenOptions;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAILPIT_ARGS: &[&str] = &[
    "--smtp",
    "<smtp_host>:<smtp_port>",
    "--listen",
    "<host:port of mailpit_api>",
    "--disable-version-check",
];

pub fn format_mailpit_args(smtp_addr: &str, listen_addr: &str) -> Vec<String> {
    MAILPIT_ARGS
        .iter()
        .map(|arg| match *arg {
            "<smtp_host>:<smtp_port>" => smtp_addr.to_owned(),
            "<host:port of mailpit_api>" => listen_addr.to_owned(),
            other => other.to_owned(),
        })
        .collect()
}

/// Resolves `host:port` and rejects any literal or DNS address outside loopback.
pub fn resolve_and_check_loopback(host: &str, port: u16) -> RingResult<SocketAddr> {
    let addrs = resolve_loopback_addrs(host, port)?;
    Ok(addrs[0])
}

fn resolve_loopback_addrs(host: &str, port: u16) -> RingResult<Vec<SocketAddr>> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if ip.is_loopback() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        return Err(RingError::new(
            "mail_policy",
            format!("host '{host}' ({ip}) is non-loopback; external mail is disabled"),
        ));
    }

    let addrs: Vec<SocketAddr> = (trimmed, port)
        .to_socket_addrs()
        .map_err(|e| {
            RingError::new(
                "mail_unavailable",
                format!("failed resolving mail host '{host}:{port}': {e}"),
            )
        })?
        .collect();
    if addrs.is_empty() {
        return Err(RingError::new(
            "mail_unavailable",
            format!("mail host '{host}' resolved to no addresses"),
        ));
    }
    for sa in &addrs {
        if !sa.ip().is_loopback() {
            return Err(RingError::new(
                "mail_policy",
                format!(
                    "mail host '{host}' resolved to non-loopback {}; external mail is disabled",
                    sa.ip()
                ),
            ));
        }
    }
    Ok(addrs)
}

fn ip_is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback())
        }
    }
}

/// Resolve `host:port` fresh on every call (never cached) and confine every
/// resulting address to `allowed_cidrs` (DNS-rebinding-safe: one address
/// outside the allowlist rejects the whole resolution). IPv4-mapped IPv6
/// addresses are normalized by `IpCidr::contains`. When
/// `require_tls_for_lan` is set, any non-loopback address with
/// `tls_mode == "none"` rejects with `mail_policy`.
pub fn resolve_and_check_allowed(
    host: &str,
    port: u16,
    allowed_cidrs: &[IpCidr],
    require_tls_for_lan: bool,
    tls_mode: &str,
) -> RingResult<Vec<SocketAddr>> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = if let Ok(ip) = trimmed.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        (trimmed, port)
            .to_socket_addrs()
            .map_err(|e| {
                RingError::new(
                    "mail_unavailable",
                    format!("failed resolving mail host '{host}:{port}': {e}"),
                )
            })?
            .collect()
    };
    if addrs.is_empty() {
        return Err(RingError::new(
            "mail_unavailable",
            format!("mail host '{host}' resolved to no addresses"),
        ));
    }
    for sa in &addrs {
        if !allowed_cidrs.iter().any(|cidr| cidr.contains(sa.ip())) {
            return Err(RingError::new(
                "mail_policy",
                format!(
                    "mail host '{host}' ({}) is outside allowed mail CIDRs",
                    sa.ip()
                ),
            ));
        }
    }
    if require_tls_for_lan
        && tls_mode == "none"
        && addrs.iter().any(|sa| !ip_is_loopback(sa.ip()))
    {
        return Err(RingError::new(
            "mail_policy",
            "smtp_tls 'none' is not permitted for non-loopback mail hosts (TLS required on LAN)",
        ));
    }
    Ok(addrs)
}

/// Days-from-civil (Howard Hinnant's algorithm) for RFC3339 arithmetic.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Add whole seconds to a `YYYY-MM-DDTHH:MM:SSZ` timestamp (relay retry
/// scheduling). Fractional seconds, when present, are truncated.
fn add_seconds_rfc3339(ts: &str, secs: i64) -> RingResult<String> {
    let invalid = || RingError::invalid_input(format!("invalid RFC3339 timestamp '{ts}'"));
    let (date_part, time_part) = ts.split_once('T').ok_or_else(invalid)?;
    let mut dparts = date_part.split('-');
    let year: i64 = dparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let month: u32 = dparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let day: u32 = dparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    if dparts.next().is_some() || !(1..=12).contains(&month) || day == 0 || day > 31 {
        return Err(invalid());
    }
    let time_clean = time_part.trim_end_matches('Z');
    let time_clean = time_clean.split('.').next().unwrap_or(time_clean);
    let mut tparts = time_clean.split(':');
    let hour: i64 = tparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let min: i64 = tparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let sec: i64 = tparts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    if tparts.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return Err(invalid());
    }
    let total = days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec + secs;
    let days = total.div_euclid(86_400);
    let rem = total.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    Ok(format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    ))
}

fn smtp_addresses_ready(addrs: &[SocketAddr], deadline: Instant) -> bool {
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if TcpStream::connect_timeout(addr, remaining.min(Duration::from_millis(50))).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod smtp_probe_tests {
    use super::*;

    #[test]
    fn smtp_probe_requires_a_successful_connect_before_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let live = listener.local_addr().unwrap();
        assert!(smtp_addresses_ready(
            &[live],
            Instant::now() + Duration::from_millis(200)
        ));
        drop(listener);

        assert!(!smtp_addresses_ready(
            &[live],
            Instant::now() + Duration::from_millis(150)
        ));
    }
}

pub struct MailpitSupervisor {
    guard: Mutex<Option<ChildProcessGuard>>,
}

impl MailpitSupervisor {
    pub fn start(cfg: &RingMailConfig, data_dir: &Path) -> std::result::Result<Self, String> {
        let Some(ref demo) = cfg.demo_server else {
            return Err("ring.mail.demo_server is not configured".to_owned());
        };
        let sha_cache = ShaCacheStore::in_data_dir(data_dir);
        sha_cache
            .verify_file(&demo.bin, None, Some(&demo.sha256))
            .map_err(|e| format!("ring.mail.demo_server sha256 mismatch: {e}"))?;

        let mail_dir = data_dir.join("ring").join("mail");
        std::fs::create_dir_all(&mail_dir)
            .map_err(|e| format!("failed creating mailpit dir '{}': {e}", mail_dir.display()))?;
        let log_path = mail_dir.join("mailpit.log");
        let stdout_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| format!("failed opening mailpit log '{}': {e}", log_path.display()))?;
        let stderr_file = stdout_file
            .try_clone()
            .map_err(|e| format!("failed cloning mailpit log handle: {e}"))?;

        let smtp_addr = format!("{}:{}", cfg.smtp_host, cfg.smtp_port);
        let listen_addr = extract_host_port_from_url(&cfg.mailpit_api)
            .unwrap_or_else(|| "127.0.0.1:8025".to_owned());
        let args = format_mailpit_args(&smtp_addr, &listen_addr);

        let mut cmd = Command::new(&demo.bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        if let Some(bin_dir) = demo.bin.parent().filter(|p| !p.as_os_str().is_empty()) {
            cmd.current_dir(bin_dir);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning mailpit '{}': {e}", demo.bin.display()))?;
        let mut guard = ChildProcessGuard::new(child)
            .map_err(|e| format!("failed wrapping mailpit in job guard: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(2);
        let smtp_host = cfg
            .smtp_host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let smtp_probe: Vec<SocketAddr> = (smtp_host, cfg.smtp_port)
            .to_socket_addrs()
            .map_err(|e| format!("failed resolving Mailpit SMTP address '{smtp_addr}': {e}"))?
            .collect();
        if smtp_probe.is_empty() {
            return Err(format!(
                "Mailpit SMTP address '{smtp_addr}' resolved to no addresses"
            ));
        }
        let mut smtp_ready = false;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = guard.try_wait() {
                let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
                let snippet: String = tail
                    .lines()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                tracing::error!(
                    exit = %status,
                    stderr = %snippet,
                    "mailpit exited within 2s; mail_unavailable"
                );
                return Err(format!("mailpit exited prematurely ({status}): {snippet}"));
            }
            if smtp_addresses_ready(&smtp_probe, deadline) {
                smtp_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !smtp_ready {
            return Err(format!(
                "Mailpit SMTP readiness timed out for '{smtp_addr}' after 2 seconds"
            ));
        }

        Ok(Self {
            guard: Mutex::new(Some(guard)),
        })
    }

    pub fn shutdown(&self) {
        if let Ok(mut g) = self.guard.lock() {
            if let Some(mut guard) = g.take() {
                guard.shutdown();
            }
        }
    }
}

impl Drop for MailpitSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub struct LettreTransport {
    cfg: RingMailConfig,
    secret_path: PathBuf,
    data_dir: Option<PathBuf>,
    store: Option<Arc<RingStore>>,
    _supervisor: Option<Arc<MailpitSupervisor>>,
}

impl LettreTransport {
    pub fn new(cfg: RingMailConfig, secret_path: PathBuf) -> Self {
        Self {
            cfg,
            secret_path,
            data_dir: None,
            store: None,
            _supervisor: None,
        }
    }

    pub fn with_supervisor(mut self, supervisor: Option<Arc<MailpitSupervisor>>) -> Self {
        self._supervisor = supervisor;
        self
    }

    /// Attach the ring store + data dir so credentials resolve per-caller
    /// (scoped secret files first, account username, legacy fallback only
    /// for the workstation admin). Legacy `new(...)` callers keep working
    /// with `data_dir = None` (legacy secret only, admin-gated).
    pub fn with_store_and_data_dir(
        mut self,
        store: Option<Arc<RingStore>>,
        data_dir: PathBuf,
    ) -> Self {
        self.store = store;
        self.data_dir = Some(data_dir);
        self
    }

    fn get_account(&self, user_id: &str) -> RingResult<Option<MailAccountRow>> {
        match &self.store {
            Some(store) => store.get_mail_account(user_id),
            None => Ok(None),
        }
    }

    /// Per-caller `(smtp_username, password)` resolution:
    /// - account row exists + disabled → `mail_policy`;
    /// - account row exists + `msg_from` conflicts with account → `mail_policy`;
    /// - username = account's non-empty `smtp_username`, else configured;
    /// - password = scoped secret (`default_user_mail_secret_path`, scope =
    ///   `caller.user_id`) when that file exists; else legacy global secret
    ///   ONLY for `caller.is_admin`; else `mail_unavailable`.
    ///   Empty username short-circuits to no password (open Mailpit relays).
    fn resolve_username_password(
        &self,
        caller: &MailCaller,
        msg_from: Option<&str>,
    ) -> RingResult<(String, Option<String>)> {
        let account = self.get_account(&caller.user_id)?;
        if let Some(acct) = &account {
            if !acct.enabled {
                return Err(RingError::new(
                    "mail_policy",
                    format!("mail account for '{}' is disabled", caller.user_id),
                ));
            }
            if let Some(raw_from) = msg_from {
                let (norm, _) = parse_strict_email_address(raw_from).map_err(|e| {
                    RingError::new("mail_policy", format!("invalid From address: {e}"))
                })?;
                if norm != acct.email_address {
                    return Err(RingError::new(
                        "mail_policy",
                        format!(
                            "conflicting From '{norm}': caller '{}' may only send as '{}'",
                            caller.user_id, acct.email_address
                        ),
                    ));
                }
            }
        }
        let username = account
            .as_ref()
            .map(|a| a.smtp_username.clone())
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| self.cfg.smtp_username.clone());
        if username.trim().is_empty() {
            return Ok((username, None));
        }
        if let Some(data_dir) = &self.data_dir {
            let scoped_path = default_user_mail_secret_path(data_dir, &caller.user_id);
            if scoped_path.exists() {
                let pwd = load_secret_scoped(&scoped_path, &caller.user_id)
                    .map_err(|e| {
                        RingError::new(
                            "mail_unavailable",
                            format!("failed reading scoped SMTP password: {e}"),
                        )
                    })?
                    .ok_or_else(|| {
                        RingError::new(
                            "mail_unavailable",
                            format!(
                                "no SMTP password stored for caller '{}'",
                                caller.user_id
                            ),
                        )
                    })?;
                return Ok((username, Some(pwd)));
            }
        }
        if caller.is_admin {
            let bytes = load_secret(&self.secret_path)
                .map_err(|e| {
                    RingError::new(
                        "mail_unavailable",
                        format!("failed reading SMTP password: {e}"),
                    )
                })?
                .ok_or_else(|| {
                    RingError::new(
                        "mail_unavailable",
                        "no SMTP password stored; run \"sovereign ring mail-password\"",
                    )
                })?;
            let pwd = String::from_utf8(bytes).map_err(|_| {
                RingError::new(
                    "mail_unavailable",
                    "stored SMTP password is not valid UTF-8",
                )
            })?;
            return Ok((username, Some(pwd)));
        }
        Err(RingError::new(
            "mail_unavailable",
            format!(
                "no SMTP password stored for caller '{}'; run \"sovereign ring mail-password --user {}\"",
                caller.user_id, caller.user_id
            ),
        ))
    }

    /// TLS parameters for `host`, attaching the configured private CA when
    /// `[ring.mail].ca_cert_path` is set. Fails closed on missing/corrupt
    /// PEM. Never accepts invalid certificates — there is intentionally no
    /// `dangerous_accept_invalid_certs` path anywhere here.
    fn build_tls_params(&self, host: &str) -> RingResult<TlsParameters> {
        let mut builder = TlsParameters::builder(host.to_owned());
        if let Some(path) = &self.cfg.ca_cert_path {
            let pem = std::fs::read(path).map_err(|e| {
                RingError::new(
                    "mail_send_failed",
                    format!("failed reading CA certificate '{}': {e}", path.display()),
                )
            })?;
            let cert = Certificate::from_pem(&pem).map_err(|e| {
                RingError::new(
                    "mail_send_failed",
                    format!("invalid CA certificate PEM '{}': {e}", path.display()),
                )
            })?;
            builder = builder.add_root_certificate(cert);
        }
        builder.build().map_err(|e| {
            RingError::new("mail_send_failed", format!("TLS parameter error: {e}"))
        })
    }
}

impl MailTransport for LettreTransport {
    fn smtp_host(&self) -> &str {
        &self.cfg.smtp_host
    }

    fn check_credentials(&self, caller: &MailCaller) -> RingResult<()> {
        let _ = self.resolve_username_password(caller, None)?;
        Ok(())
    }

    fn send<'a>(&'a self, caller: &'a MailCaller, msg: &'a OutgoingMail) -> MailFuture<'a, String> {
        Box::pin(async move {
            for raw in msg.to.iter().chain(&msg.cc) {
                let (_, domain) = parse_strict_email_address(raw).map_err(|err| {
                    RingError::new(
                        "mail_policy",
                        format!("invalid mail recipient '{raw}': {err}"),
                    )
                })?;
                if !self
                    .cfg
                    .allowed_recipient_domains
                    .iter()
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case(&domain))
                {
                    return Err(RingError::new(
                        "mail_policy",
                        format!("recipient domain '{domain}' is not allowed"),
                    ));
                }
            }

            let resolved_addrs = resolve_and_check_allowed(
                &self.cfg.smtp_host,
                self.cfg.smtp_port,
                &self.cfg.allowed_host_cidrs,
                true,
                &self.cfg.smtp_tls,
            )?;
            let resolved = resolved_addrs[0];

            let (smtp_username, password) =
                self.resolve_username_password(caller, Some(&msg.from))?;

            let from_addr: Address = msg.from.parse().map_err(|e| {
                RingError::new("mail_send_failed", format!("invalid From address: {e}"))
            })?;
            let mut builder = Message::builder()
                .from(Mailbox::new(None, from_addr))
                .subject(msg.subject.clone());

            for to_raw in &msg.to {
                let addr: Address = to_raw.parse().map_err(|e| {
                    RingError::new(
                        "mail_send_failed",
                        format!("invalid To address '{to_raw}': {e}"),
                    )
                })?;
                builder = builder.to(Mailbox::new(None, addr));
            }
            for cc_raw in &msg.cc {
                let addr: Address = cc_raw.parse().map_err(|e| {
                    RingError::new(
                        "mail_send_failed",
                        format!("invalid Cc address '{cc_raw}': {e}"),
                    )
                })?;
                builder = builder.cc(Mailbox::new(None, addr));
            }
            if let Some(ref reply_id) = msg.in_reply_to {
                let trimmed = reply_id.trim();
                if !trimmed.is_empty() && !trimmed.bytes().any(|b| b.is_ascii_control()) {
                    builder = builder.in_reply_to(trimmed.to_owned());
                }
            }

            let message_id = format!("<{}@maos.local>", uuid::Uuid::new_v4().simple());
            builder = builder.message_id(Some(message_id.clone()));

            let email = if msg.attachments.is_empty() {
                builder.body(msg.body.clone()).map_err(|e| {
                    RingError::new("mail_send_failed", format!("failed building email: {e}"))
                })?
            } else {
                let mut multipart =
                    MultiPart::mixed().singlepart(SinglePart::plain(msg.body.clone()));
                for att in &msg.attachments {
                    let bytes = verify_and_read_attachment_bytes(att)?;
                    let ctype = content_type_for_filename(&att.name);
                    multipart =
                        multipart.singlepart(Attachment::new(att.name.clone()).body(bytes, ctype));
                }
                builder.multipart(multipart).map_err(|e| {
                    RingError::new(
                        "mail_send_failed",
                        format!("failed building multipart email: {e}"),
                    )
                })?
            };

            let resolved_host = resolved.ip().to_string();
            let mut transport_builder =
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(resolved_host)
                    .port(resolved.port())
                    .timeout(Some(Duration::from_secs(15)));

            transport_builder = match self.cfg.smtp_tls.as_str() {
                "none" => transport_builder.tls(Tls::None),
                "starttls" => {
                    let tls_params = self.build_tls_params(&self.cfg.smtp_host)?;
                    transport_builder.tls(Tls::Required(tls_params))
                }
                "tls" => {
                    let tls_params = self.build_tls_params(&self.cfg.smtp_host)?;
                    transport_builder.tls(Tls::Wrapper(tls_params))
                }
                other => {
                    return Err(RingError::new(
                        "mail_send_failed",
                        format!("unsupported smtp_tls mode '{other}'"),
                    ));
                }
            };

            if let Some(pwd) = password {
                transport_builder =
                    transport_builder.credentials(Credentials::new(smtp_username, pwd));
            }

            let mailer = transport_builder.build();
            mailer.send(email).await.map_err(|e| {
                RingError::new("mail_send_failed", format!("SMTP send failed: {e}"))
            })?;

            Ok(message_id)
        })
    }
}

pub struct MailpitReader {
    cfg: RingMailConfig,
    store: Option<Arc<RingStore>>,
    _supervisor: Option<Arc<MailpitSupervisor>>,
}

impl MailpitReader {
    pub fn new(cfg: RingMailConfig) -> RingResult<Self> {
        Ok(Self {
            cfg,
            store: None,
            _supervisor: None,
        })
    }

    pub fn with_supervisor(mut self, supervisor: Option<Arc<MailpitSupervisor>>) -> Self {
        self._supervisor = supervisor;
        self
    }

    /// Attach the ring store so searches/reads can be scoped to the
    /// caller's mailbox address (defense-in-depth over the catch-all).
    /// Without a store (or without an account row) legacy unfiltered
    /// behavior is preserved for eval fixtures.
    pub fn with_store(mut self, store: Option<Arc<RingStore>>) -> Self {
        self.store = store;
        self
    }

    fn account_email(&self, caller: &MailCaller) -> RingResult<Option<String>> {
        match &self.store {
            Some(store) => Ok(store
                .get_mail_account(&caller.user_id)?
                .map(|a| a.email_address)),
            None => Ok(None),
        }
    }

    fn build_pinned_client(&self) -> RingResult<reqwest::Client> {
        let (host, port) = extract_url_host_and_port(&self.cfg.mailpit_api).ok_or_else(|| {
            RingError::new(
                "mail_policy",
                format!("invalid mailpit_api URL '{}'", self.cfg.mailpit_api),
            )
        })?;
        let host_clean = host.trim().trim_start_matches('[').trim_end_matches(']');
        let addrs = resolve_loopback_addrs(host_clean, port)?;
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if host_clean.parse::<IpAddr>().is_err() {
            builder = builder.resolve_to_addrs(host_clean, &addrs);
        }
        builder
            .build()
            .map_err(|e| RingError::new("mail_unavailable", format!("reqwest init failed: {e}")))
    }

    fn base_url(&self) -> &str {
        self.cfg.mailpit_api.trim_end_matches('/')
    }
}

#[derive(Debug, Deserialize)]
struct MailpitAddress {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Address", default)]
    address: String,
}

impl MailpitAddress {
    fn format_display(&self) -> String {
        let addr = self.address.trim();
        let name = self.name.trim();
        if name.is_empty() {
            addr.to_owned()
        } else {
            format!("{name} <{addr}>")
        }
    }
}

#[derive(Debug, Deserialize)]
struct MailpitAttachment {
    #[serde(rename = "FileName", default)]
    file_name: String,
    #[serde(rename = "Size", default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct MailpitListMessage {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "From")]
    from: Option<MailpitAddress>,
    #[serde(rename = "To", default)]
    to: Vec<MailpitAddress>,
    #[serde(rename = "Subject", default)]
    subject: String,
    #[serde(rename = "Created", default)]
    created: String,
    #[serde(rename = "Snippet", default)]
    snippet: String,
    #[serde(rename = "Attachments", default)]
    attachments: u64,
}

#[derive(Debug, Deserialize)]
struct MailpitListResponse {
    #[serde(default)]
    messages: Vec<MailpitListMessage>,
}

#[derive(Debug, Deserialize)]
struct MailpitMessageDetail {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "From")]
    from: Option<MailpitAddress>,
    #[serde(rename = "To", default)]
    to: Vec<MailpitAddress>,
    #[serde(rename = "Cc", default)]
    cc: Vec<MailpitAddress>,
    #[serde(rename = "Subject", default)]
    subject: String,
    #[serde(rename = "Date", default)]
    date: String,
    #[serde(rename = "Created", default)]
    created: String,
    #[serde(rename = "Text", default)]
    text: String,
    #[serde(rename = "HTML", default)]
    html: String,
    #[serde(rename = "Attachments", default)]
    attachments: Vec<MailpitAttachment>,
}

/// True when any of From/To/Cc (bare-address normalized, case-insensitive)
/// equals the caller's account address. Pure predicate for the Mailpit
/// catch-all defense-in-depth filter.
fn mailpit_matches_account(from: &str, to: &[String], cc: &[String], email: &str) -> bool {
    let want = email.trim().to_ascii_lowercase();
    if want.is_empty() {
        return false;
    }
    std::iter::once(from)
        .chain(to.iter().map(|s| s.as_str()))
        .chain(cc.iter().map(|s| s.as_str()))
        .any(|header| {
            let bare =
                extract_bare_email_from_header(header).unwrap_or_else(|_| header.trim().to_owned());
            bare.eq_ignore_ascii_case(&want)
        })
}

impl MailReader for MailpitReader {
    fn search<'a>(
        &'a self,
        caller: &'a MailCaller,
        query: &'a MailSearchQuery,
    ) -> MailFuture<'a, Vec<MailSearchItem>> {
        Box::pin(async move {
            let filter_email = self.account_email(caller)?;
            let http = self.build_pinned_client()?;
            let limit = query.limit.clamp(1, 20);
            let q = query.query.trim();
            let url = if q.is_empty() {
                format!("{}/api/v1/messages?limit={limit}", self.base_url())
            } else {
                format!(
                    "{}/api/v1/search?query={}&limit={limit}",
                    self.base_url(),
                    crate::tui::client::encode_query_component(q)
                )
            };

            let resp = http.get(&url).send().await.map_err(|e| {
                RingError::new("mail_unavailable", format!("mailpit request failed: {e}"))
            })?;
            if !resp.status().is_success() {
                return Err(RingError::new(
                    "mail_unavailable",
                    format!("mailpit returned HTTP {}", resp.status().as_u16()),
                ));
            }
            let parsed: MailpitListResponse = resp.json().await.map_err(|e| {
                RingError::new("mail_unavailable", format!("invalid mailpit JSON: {e}"))
            })?;

            let mut items = Vec::new();
            for m in parsed.messages {
                // Defense-in-depth: with an account binding, the catch-all
                // only ever surfaces this caller's own mail.
                if let Some(ref email) = filter_email {
                    let from_bare = m
                        .from
                        .as_ref()
                        .map(|a| a.address.clone())
                        .unwrap_or_default();
                    let to_bare: Vec<String> =
                        m.to.iter().map(|a| a.address.clone()).collect();
                    if !mailpit_matches_account(&from_bare, &to_bare, &[], email) {
                        continue;
                    }
                }
                let from_str = m
                    .from
                    .as_ref()
                    .map(|a| a.format_display())
                    .unwrap_or_default();
                if let Some(ref f_filter) = query.from {
                    if !from_str
                        .to_ascii_lowercase()
                        .contains(&f_filter.trim().to_ascii_lowercase())
                    {
                        continue;
                    }
                }
                if let Some(ref since) = query.since {
                    let d = m.created.get(..10).unwrap_or("");
                    if !d.is_empty() && d < since.as_str() {
                        continue;
                    }
                }
                items.push(MailSearchItem {
                    backend_id: m.id,
                    from: from_str,
                    to: m.to.iter().map(|a| a.format_display()).collect(),
                    subject: m.subject,
                    date: m.created,
                    snippet: m.snippet,
                    has_attachments: m.attachments > 0,
                });
                if items.len() >= limit {
                    break;
                }
            }
            Ok(items)
        })
    }

    fn read<'a>(
        &'a self,
        caller: &'a MailCaller,
        backend_id: &'a str,
    ) -> MailFuture<'a, MailMessage> {
        Box::pin(async move {
            let filter_email = self.account_email(caller)?;
            let http = self.build_pinned_client()?;
            let url = format!(
                "{}/api/v1/message/{}",
                self.base_url(),
                crate::tui::client::encode_query_component(backend_id)
            );
            let resp = http.get(&url).send().await.map_err(|e| {
                RingError::new("mail_unavailable", format!("mailpit read failed: {e}"))
            })?;
            if !resp.status().is_success() {
                return Err(RingError::new(
                    "mail_unavailable",
                    format!("mailpit read HTTP {}", resp.status().as_u16()),
                ));
            }
            let detail: MailpitMessageDetail = resp.json().await.map_err(|e| {
                RingError::new(
                    "mail_unavailable",
                    format!("invalid mailpit detail JSON: {e}"),
                )
            })?;
            if let Some(ref email) = filter_email {
                let from_bare = detail
                    .from
                    .as_ref()
                    .map(|a| a.address.clone())
                    .unwrap_or_default();
                let to_bare: Vec<String> =
                    detail.to.iter().map(|a| a.address.clone()).collect();
                let cc_bare: Vec<String> =
                    detail.cc.iter().map(|a| a.address.clone()).collect();
                if !mailpit_matches_account(&from_bare, &to_bare, &cc_bare, email) {
                    return Err(RingError::new(
                        "not_found",
                        format!("message '{backend_id}' not found"),
                    ));
                }
            }
            let date = if detail.date.is_empty() {
                detail.created
            } else {
                detail.date
            };
            Ok(MailMessage {
                backend_id: detail.id,
                from: detail
                    .from
                    .as_ref()
                    .map(|a| a.address.trim().to_owned())
                    .unwrap_or_default(),
                to: detail
                    .to
                    .iter()
                    .map(|a| a.address.trim().to_owned())
                    .collect(),
                cc: detail
                    .cc
                    .iter()
                    .map(|a| a.address.trim().to_owned())
                    .collect(),
                subject: detail.subject,
                date,
                body_text: (!detail.text.is_empty()).then_some(detail.text),
                body_html: (!detail.html.is_empty()).then_some(detail.html),
                attachments: detail
                    .attachments
                    .into_iter()
                    .map(|a| MailAttachmentInfo {
                        name: a.file_name,
                        size: a.size,
                    })
                    .collect(),
            })
        })
    }
}

/// One resolved relay peer (config and store rows merged; store wins on
/// duplicate `peer_id`).
#[derive(Clone)]
struct PeerTarget {
    peer_id: String,
    base_url: String,
    cidr: IpCidr,
    ca_cert_path: Option<PathBuf>,
    domain: String,
}

fn relay_backoff_secs(attempts: i64) -> i64 {
    let shift = attempts.clamp(0, 7) as u32;
    (30i64 << shift).min(3600)
}

fn daemon_id() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "maos-daemon".to_owned())
}

/// Hybrid backend for `reader = "local"`: the built-in per-user store is the
/// system of record. Sends land locally first (sender authority + unknown
/// local recipient checks), then peer-domain recipients go over the signed
/// MAOS-to-MAOS HTTPS relay (queued on failure), and any remaining external
/// recipients go via lettre SMTP. When every recipient is local or peered,
/// no SMTP dial happens at all — single-PC local mail works with nothing
/// listening anywhere.
pub struct HybridMailBackend {
    store: Arc<RingStore>,
    local: Arc<LocalMailboxBackend>,
    lettre: Arc<LettreTransport>,
    cfg: RingMailConfig,
    data_dir: PathBuf,
}

impl HybridMailBackend {
    pub fn new(store: Arc<RingStore>, cfg: RingMailConfig, data_dir: PathBuf) -> Self {
        let local = Arc::new(LocalMailboxBackend::with_local_domains(
            Arc::clone(&store),
            cfg.local_domains.clone(),
        ));
        let secret_path = default_mail_secret_path(&data_dir);
        let lettre = Arc::new(
            LettreTransport::new(cfg.clone(), secret_path)
                .with_store_and_data_dir(Some(Arc::clone(&store)), data_dir.clone()),
        );
        Self {
            store,
            local,
            lettre,
            cfg,
            data_dir,
        }
    }

    fn peer_targets(&self) -> Vec<PeerTarget> {
        let mut by_id: std::collections::BTreeMap<String, PeerTarget> =
            std::collections::BTreeMap::new();
        for peer in &self.cfg.peers {
            if peer.enabled {
                by_id.insert(
                    peer.peer_id.clone(),
                    PeerTarget {
                        peer_id: peer.peer_id.clone(),
                        base_url: peer.base_url.clone(),
                        cidr: peer.cidr,
                        ca_cert_path: peer.ca_cert_path.clone(),
                        domain: peer.domain.trim().to_ascii_lowercase(),
                    },
                );
            }
        }
        if let Ok(rows) = self.store.list_mail_peers() {
            for row in rows {
                if !row.enabled {
                    continue;
                }
                if let Ok(cidr) = IpCidr::parse(&row.cidr) {
                    by_id.insert(
                        row.peer_id.clone(),
                        PeerTarget {
                            peer_id: row.peer_id.clone(),
                            base_url: row.base_url.clone(),
                            cidr,
                            ca_cert_path: (!row.ca_pem_path.trim().is_empty())
                                .then(|| PathBuf::from(row.ca_pem_path.trim())),
                            domain: row.domain.trim().to_ascii_lowercase(),
                        },
                    );
                }
            }
        }
        by_id.into_values().collect()
    }

    fn peer_secret(&self, peer_id: &str) -> RingResult<String> {
        let scope = format!("peer:{peer_id}");
        let path = default_user_mail_secret_path(&self.data_dir, &scope);
        load_secret_scoped(&path, &scope)
            .map_err(|e| {
                RingError::new(
                    "mail_unavailable",
                    format!("failed reading peer secret for '{peer_id}': {e}"),
                )
            })?
            .ok_or_else(|| {
                RingError::new(
                    "mail_unavailable",
                    format!("no peer secret stored for '{peer_id}'"),
                )
            })
    }

    async fn post_envelope(&self, peer: &PeerTarget, envelope_json: &str) -> RingResult<()> {
        let secret = self.peer_secret(&peer.peer_id)?;
        let (host, port) = extract_url_host_and_port(&peer.base_url).ok_or_else(|| {
            RingError::new(
                "mail_policy",
                format!("invalid peer base_url '{}'", peer.base_url),
            )
        })?;
        let is_https = peer.base_url.trim().to_ascii_lowercase().starts_with("https://");
        let tls_mode = if is_https { "tls" } else { "none" };
        let addrs = resolve_and_check_allowed(&host, port, &[peer.cidr], true, tls_mode)?;
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        let ca_path = peer.ca_cert_path.clone().or_else(|| self.cfg.ca_cert_path.clone());
        if let Some(ca) = &ca_path {
            let pem = std::fs::read(ca).map_err(|e| {
                RingError::new(
                    "mail_send_failed",
                    format!("failed reading CA certificate '{}': {e}", ca.display()),
                )
            })?;
            let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| {
                RingError::new(
                    "mail_send_failed",
                    format!("invalid CA certificate PEM '{}': {e}", ca.display()),
                )
            })?;
            builder = builder.add_root_certificate(cert);
        }
        let host_clean = host.trim().trim_start_matches('[').trim_end_matches(']');
        if host_clean.parse::<IpAddr>().is_err() {
            builder = builder.resolve_to_addrs(host_clean, &addrs);
        }
        let client = builder.build().map_err(|e| {
            RingError::new("mail_unavailable", format!("relay client init failed: {e}"))
        })?;
        let parsed: crate::ring_mail_relay::PeerRelayEnvelope = serde_json::from_str(envelope_json)
            .map_err(|e| {
                RingError::new(
                    "mail_send_failed",
                    format!("invalid stored relay envelope: {e}"),
                )
            })?;
        let signature = crate::ring_mail_relay::sign_relay(
            &crate::ring_mail_relay::peer_key_bytes(&secret),
            &parsed,
        );
        let url = format!("{}/api/ring/mail/relay", peer.base_url.trim_end_matches('/'));
        let resp = client
            .post(&url)
            .header("content-type", "application/json")
            .header("x-maos-peer-id", peer.peer_id.clone())
            .header("x-maos-signature", signature)
            .body(envelope_json.to_owned())
            .send()
            .await
            .map_err(|e| {
                RingError::new(
                    "mail_unavailable",
                    format!("peer relay to '{}' failed: {e}", peer.peer_id),
                )
            })?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(RingError::new(
                "mail_unavailable",
                format!(
                    "peer relay to '{}' returned HTTP {}",
                    peer.peer_id,
                    resp.status().as_u16()
                ),
            ))
        }
    }

    fn build_envelope(
        &self,
        peer_id: &str,
        caller: &MailCaller,
        msg: &OutgoingMail,
        to: &[String],
        cc: &[String],
        _message_id: &str,
    ) -> RingResult<(String, String)> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let from_addr = self.store.derive_from_address(
            &caller.user_id,
            Some(&msg.from),
            &msg.from,
        )?;
        let idempotency_key = sovereign_safety::hash_data(&serde_json::json!([
            from_addr, to, cc, msg.subject, nonce
        ]));
        let envelope = crate::ring_mail_relay::PeerRelayEnvelope {
            key_id: peer_id.to_owned(),
            daemon_id: daemon_id(),
            author_user_id: caller.user_id.clone(),
            from_addr,
            to: to.to_vec(),
            cc: cc.to_vec(),
            subject: msg.subject.clone(),
            body_text: msg.body.clone(),
            ts,
            nonce,
            idempotency_key: idempotency_key.clone(),
        };
        let text = serde_json::to_string(&envelope).map_err(|e| {
            RingError::new("mail_send_failed", format!("failed serializing relay envelope: {e}"))
        })?;
        Ok((text, idempotency_key))
    }

    /// One drain pass over due relay rows: POST each due envelope to its
    /// peer (CIDR re-verified per resolve inside `post_envelope`), mark
    /// delivered on success, else reschedule with exponential backoff
    /// (30s × 2^attempts, capped at 1h). Returns delivered count.
    pub async fn drain_relay_queue_once(&self, now: &str) -> RingResult<usize> {
        let due = self.store.due_relays(now, 20)?;
        let mut delivered = 0usize;
        for row in due {
            let peer = self
                .peer_targets()
                .into_iter()
                .find(|p| p.peer_id == row.peer_id);
            let result = match peer {
                Some(peer) => self.post_envelope(&peer, &row.envelope_json).await,
                None => Err(RingError::new(
                    "mail_unavailable",
                    format!("peer '{}' missing or disabled", row.peer_id),
                )),
            };
            match result {
                Ok(()) => {
                    self.store.mark_relay_delivered(&row.queue_id)?;
                    delivered += 1;
                }
                Err(e) => {
                    let next = add_seconds_rfc3339(now, relay_backoff_secs(row.attempts))
                        .unwrap_or_else(|_| now.to_owned());
                    self.store
                        .mark_relay_failed(&row.queue_id, &e.message, &next)?;
                }
            }
        }
        Ok(delivered)
    }
}

impl MailTransport for HybridMailBackend {
    fn smtp_host(&self) -> &str {
        "local"
    }

    fn check_credentials(&self, caller: &MailCaller) -> RingResult<()> {
        // Local account gate only; SMTP credentials are verified lazily at
        // actual external send time inside LettreTransport.
        self.local.check_credentials(caller)
    }

    fn send<'a>(
        &'a self,
        caller: &'a MailCaller,
        msg: &'a OutgoingMail,
    ) -> MailFuture<'a, String> {
        Box::pin(async move {
            // 1. Local store first: derives/verifies From, rejects unknown
            // local recipients fail-closed, writes sent + local inbox rows.
            let message_id = self.local.send(caller, msg).await?;

            // 2. Classify remaining recipients: peer-domain → signed relay,
            // everything else external → SMTP below. Local-domain recipients
            // were delivered (or the send already failed) in step 1.
            let peers = if self.cfg.relay_enabled {
                self.peer_targets()
            } else {
                Vec::new()
            };
            let mut by_peer: std::collections::BTreeMap<String, (PeerTarget, Vec<String>, Vec<String>)> =
                std::collections::BTreeMap::new();
            let mut smtp_to: Vec<String> = Vec::new();
            let mut smtp_cc: Vec<String> = Vec::new();
            for (is_cc, list) in [(false, &msg.to), (true, &msg.cc)] {
                for raw in list {
                    let (norm, domain) = parse_strict_email_address(raw).map_err(|e| {
                        RingError::new("mail_policy", format!("invalid recipient '{raw}': {e}"))
                    })?;
                    if self
                        .cfg
                        .local_domains
                        .iter()
                        .any(|d| d.trim().eq_ignore_ascii_case(&domain))
                    {
                        continue; // delivered locally in step 1
                    }
                    match peers.iter().find(|p| p.domain.eq_ignore_ascii_case(&domain)) {
                        Some(peer) => {
                            let entry = by_peer
                                .entry(peer.peer_id.clone())
                                .or_insert_with(|| (peer.clone(), Vec::new(), Vec::new()));
                            if is_cc {
                                entry.2.push(norm);
                            } else {
                                entry.1.push(norm);
                            }
                        }
                        None => {
                            if is_cc {
                                smtp_cc.push(norm);
                            } else {
                                smtp_to.push(norm);
                            }
                        }
                    }
                }
            }

            // 3. Peer relay per peer; failures queue for background retry
            // (local delivery already succeeded, so never fail the send).
            for (_peer_id, (peer, to, cc)) in by_peer {
                let (envelope_json, idempotency_key) =
                    self.build_envelope(&peer.peer_id, caller, msg, &to, &cc, &message_id)?;
                if let Err(e) = self.post_envelope(&peer, &envelope_json).await {
                    tracing::warn!(
                        peer = %peer.peer_id,
                        error = %e.message,
                        "peer relay failed; queued for retry"
                    );
                    let next_retry = add_seconds_rfc3339(&now_utc_rfc3339(), 30)
                        .unwrap_or_else(|_| now_utc_rfc3339());
                    if let Err(qe) = self.store.enqueue_relay(
                        &peer.peer_id,
                        &caller.user_id,
                        &envelope_json,
                        &idempotency_key,
                        &next_retry,
                    ) {
                        tracing::warn!(
                            peer = %peer.peer_id,
                            error = %qe.message,
                            "failed to queue peer relay envelope"
                        );
                    }
                }
            }

            // 4. Remaining external recipients go via SMTP — only now, and
            // only when at least one such recipient exists.
            if !smtp_to.is_empty() || !smtp_cc.is_empty() {
                let filtered = OutgoingMail {
                    to: smtp_to,
                    cc: smtp_cc,
                    ..msg.clone()
                };
                self.lettre.send(caller, &filtered).await?;
            }

            Ok(message_id)
        })
    }
}

impl MailReader for HybridMailBackend {
    fn search<'a>(
        &'a self,
        caller: &'a MailCaller,
        query: &'a MailSearchQuery,
    ) -> MailFuture<'a, Vec<MailSearchItem>> {
        self.local.search(caller, query)
    }

    fn read<'a>(
        &'a self,
        caller: &'a MailCaller,
        backend_id: &'a str,
    ) -> MailFuture<'a, MailMessage> {
        self.local.read(caller, backend_id)
    }
}

/// Background relay-retry loop: drains due envelopes every 30s. Holds only a
/// `Weak` to the backend, so it exits cleanly on the next tick after the
/// runtime (the last strong owner) is dropped at shutdown.
pub fn spawn_relay_retry_loop(hybrid: Arc<HybridMailBackend>) {
    let weak = Arc::downgrade(&hybrid);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let Some(backend) = weak.upgrade() else {
                break;
            };
            if let Err(e) = backend.drain_relay_queue_once(&now_utc_rfc3339()).await {
                tracing::warn!(error = %e.message, "relay queue drain failed");
            }
        }
    });
}

fn content_type_for_filename(name: &str) -> ContentType {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "pdf" => "application/pdf",
        "csv" => "text/csv",
        "txt" | "md" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "application/octet-stream",
    };
    ContentType::parse(mime).unwrap_or(ContentType::TEXT_PLAIN)
}

fn extract_host_port_from_url(url: &str) -> Option<String> {
    let (host, port) = extract_url_host_and_port(url)?;
    if host.contains(':') {
        Some(format!("[{host}]:{port}"))
    } else {
        Some(format!("{host}:{port}"))
    }
}

fn extract_url_host_and_port(url: &str) -> Option<(String, u16)> {
    let trimmed = url.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        (80u16, r)
    } else {
        (443u16, trimmed.strip_prefix("https://")?)
    };
    let authority = rest.split('/').next()?;
    let host_port = authority.rsplit('@').next()?;
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let (addr, after) = bracketed.split_once(']')?;
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return (!addr.is_empty()).then(|| (addr.to_owned(), port));
    }
    if let Some((host, p_str)) = host_port.split_once(':') {
        let port = p_str.parse::<u16>().unwrap_or(default_port);
        return (!host.is_empty()).then(|| (host.to_owned(), port));
    }
    (!host_port.is_empty()).then(|| (host_port.to_owned(), default_port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{IpCidr, RingMailConfig, RingMailPeerConfig};
    use sovereign_agent::ring::{LocalMailboxBackend, RingStore};
    use sovereign_safety::{
        default_user_mail_secret_path, load_secret_scoped, store_secret, store_secret_scoped,
    };
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const TEST_CA_PEM: &str = "-----BEGIN CERTIFICATE-----\n\
MIIDDzCCAfegAwIBAgIUXAmgq9R6z4IyyPHDfNrjlq2AXVYwDQYJKoZIhvcNAQEL\n\
BQAwFzEVMBMGA1UEAwwMTUFPUyBUZXN0IENBMB4XDTI2MTIxODA4MDgyNloXDTM2\n\
MTIxNTA4MDgyNlowFzEVMBMGA1UEAwwMTUFPUyBUZXN0IENBMIIBIjANBgkqhkiG\n\
9w0BAQEFAAOCAQ8AMIIBCgKCAQEAqAeyKzd030ZRzphC1BC6J4NRfDAMvr0FbLr9\n\
fQyeIgUvo3uyj4IshQlZ5ruhUd/PPK6bHlyA82TA36AwYfkodZyh9wIOg5MiqeKl\n\
4tTYYqKZh5eyPOUkp7TmRCPOkxwdX2stJB9uYYUv1MkeqouBrpqlQgcOl0iOPi9L\n\
5TbTSLNT9CZMfdxfnqBQd45U+48z94qRSX9UO0aL/5eXRB7GgNAt8i8Eylvgp3Lm\n\
Ort9BLgc8QuoWuWWcO1su6nnIiiCfgsLILSjdXaPBlZZ4H+EuwURgucP9xNC+pM1\n\
dN6DIj6VOGfepVK4jicAk8f2tkH3P2k+SYVmMSnYUOx7C0eADQIDAQABo1MwUTAd\n\
BgNVHQ4EFgQUqlfvea6QfORs2qMORgXZ9sTILhcwHwYDVR0jBBgwFoAUqlfvea6Q\n\
fORs2qMORgXZ9sTILhcwDwYDVR0TAQH/BAUwAwEB/zANBgkqhkiG9w0BAQsFAAOC\n\
AQEAfoveoySGEZAeIYPGgKKcUQjE5xzpQqfQr+DDk/avIqPiJfDtum99t3EgwyAh\n\
15ETwWoDbjPSteEmM8850bW/YltjgOUyPpG4rkVSod7qLAD8cFyGv3GdJkU3/U05\n\
voUJse1lrvEqce77b0l/aHZQYxywr1Uwh1kxQAEDbVqSHfNS8KxEv5jkyk+TbbON\n\
17PBrLkpaq/GeJ91WPC8E286KCqz4qemSGkVcskPc61KU5TR9548/puVUiUtnLJy\n\
tDLZutow8Yv1tYC5JDz551vD+v9QJjPsMY+ISvxrWf1pNftyY0p1j8IQ0ubmlSXi\n\
vdcqLxhnpKv5E3+6w/yLwaVczw==\n\
-----END CERTIFICATE-----\n";

    fn cidrs(list: &[&str]) -> Vec<IpCidr> {
        list.iter().map(|c| IpCidr::parse(c).unwrap()).collect()
    }

    fn test_cfg() -> RingMailConfig {
        RingMailConfig {
            enabled: true,
            smtp_host: "127.0.0.1".to_owned(),
            smtp_port: 1025,
            smtp_tls: "none".to_owned(),
            smtp_username: "ring-smtp".to_owned(),
            from_address: "ring@maos.local".to_owned(),
            allowed_recipient_domains: vec!["maos.local".to_owned(), "peer.local".to_owned()],
            allowed_host_cidrs: cidrs(&["127.0.0.0/8", "::1/128"]),
            ca_cert_path: None,
            relay_enabled: false,
            peers: Vec::new(),
            local_domains: vec!["maos.local".to_owned()],
            max_recipients: 5,
            max_attachments: 5,
            max_attachment_mb: 10,
            send_delay_secs: 0,
            reader: "local".to_owned(),
            mailpit_api: "http://127.0.0.1:8025".to_owned(),
            demo_server: None,
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "maos_ring_mail_{label}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_test_store(dir: &Path) -> Arc<RingStore> {
        Arc::new(RingStore::open(dir.join("ring.sqlite")).unwrap())
    }

    // ---- resolve_and_check_allowed ----

    #[test]
    fn resolve_allowed_literal_loopback_and_lan() {
        let loopback = cidrs(&["127.0.0.0/8", "::1/128"]);
        assert!(resolve_and_check_allowed("127.0.0.1", 1025, &loopback, true, "none").is_ok());
        assert!(resolve_and_check_allowed("::1", 1025, &loopback, true, "none").is_ok());
        let lan = cidrs(&["192.168.1.0/24"]);
        assert!(resolve_and_check_allowed("192.168.1.50", 587, &lan, true, "starttls").is_ok());
        // Outside every CIDR rejects even with TLS.
        let err = resolve_and_check_allowed("192.168.1.50", 587, &loopback, true, "starttls")
            .unwrap_err();
        assert_eq!(err.code, "mail_policy");
        // IPv4-mapped IPv6 literal is normalized before the CIDR check.
        assert!(resolve_and_check_allowed("::ffff:192.168.1.50", 587, &lan, true, "tls").is_ok());
        assert!(resolve_and_check_allowed("::ffff:192.168.1.50", 587, &loopback, true, "tls").is_err());
    }

    #[test]
    fn resolve_allowed_tls_none_rejected_off_loopback() {
        let lan = cidrs(&["192.168.1.0/24"]);
        let err = resolve_and_check_allowed("192.168.1.50", 587, &lan, true, "none").unwrap_err();
        assert_eq!(err.code, "mail_policy");
        assert!(err.message.contains("TLS"), "err={}", err.message);
        // Loopback with tls=none stays fine; require_tls_for_lan=false opts out.
        assert!(resolve_and_check_allowed("127.0.0.1", 1025, &cidrs(&["127.0.0.0/8"]), true, "none").is_ok());
        assert!(resolve_and_check_allowed("192.168.1.50", 587, &lan, false, "none").is_ok());
    }

    #[test]
    fn resolve_allowed_dns_localhost_checks_all_addrs() {
        let loopback = cidrs(&["127.0.0.0/8", "::1/128"]);
        let addrs = resolve_and_check_allowed("localhost", 1025, &loopback, true, "none").unwrap();
        assert!(!addrs.is_empty());
        assert!(addrs.iter().all(|a| a.ip().is_loopback() || a.ip().to_string().contains(':')));
    }

    // ---- credentials ----

    fn lettre_with_store(label: &str) -> (LettreTransport, Arc<RingStore>, PathBuf, PathBuf) {
        let dir = temp_dir(label);
        let store = open_test_store(&dir);
        let legacy_path = dir.join("ring-mail.secret");
        store_secret(&legacy_path, b"legacy-pw").unwrap();
        let transport =
            LettreTransport::new(test_cfg(), legacy_path.clone())
                .with_store_and_data_dir(Some(Arc::clone(&store)), dir.clone());
        (transport, store, dir, legacy_path)
    }

    #[test]
    fn credentials_scoped_preferred_and_username_from_account() {
        let (transport, store, dir, _legacy) = lettre_with_store("cred_scoped");
        store
            .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya-smtp", true)
            .unwrap();
        let scoped_path = default_user_mail_secret_path(&dir, "priya");
        store_secret_scoped(&scoped_path, "scoped-pw", "priya").unwrap();
        let (user, pwd) = transport
            .resolve_username_password(&MailCaller::new("priya", false), Some("priya@maos.local"))
            .unwrap();
        assert_eq!(user, "priya-smtp");
        assert_eq!(pwd.as_deref(), Some("scoped-pw"));
    }

    #[test]
    fn credentials_legacy_fallback_admin_only() {
        let (transport, _store, _dir, _legacy) = lettre_with_store("cred_legacy");
        // Admin (workstation) with no account row falls back to legacy secret.
        let (user, pwd) = transport
            .resolve_username_password(&MailCaller::new("osuser", true), None)
            .unwrap();
        assert_eq!(user, "ring-smtp");
        assert_eq!(pwd.as_deref(), Some("legacy-pw"));
        // Non-admin without a scoped secret must NOT read the legacy secret.
        let err = transport
            .resolve_username_password(&MailCaller::new("osuser", false), None)
            .unwrap_err();
        assert_eq!(err.code, "mail_unavailable");
    }

    #[test]
    fn credentials_disabled_account_and_conflicting_from_rejected() {
        let (transport, store, dir, _legacy) = lettre_with_store("cred_conflict");
        store
            .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya", true)
            .unwrap();
        let err = transport
            .resolve_username_password(&MailCaller::new("priya", false), Some("evil@maos.local"))
            .unwrap_err();
        assert_eq!(err.code, "mail_policy");

        store
            .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya", false)
            .unwrap();
        let scoped_path = default_user_mail_secret_path(&dir, "priya");
        store_secret_scoped(&scoped_path, "scoped-pw", "priya").unwrap();
        let err = transport
            .resolve_username_password(&MailCaller::new("priya", false), None)
            .unwrap_err();
        assert_eq!(err.code, "mail_policy");
    }

    #[test]
    fn credentials_empty_username_needs_no_password() {
        let mut cfg = test_cfg();
        cfg.smtp_username = String::new();
        let dir = temp_dir("cred_empty");
        let transport = LettreTransport::new(cfg, dir.join("missing.secret"))
            .with_store_and_data_dir(None, dir.clone());
        let (user, pwd) = transport
            .resolve_username_password(&MailCaller::new("priya", false), None)
            .unwrap();
        assert_eq!(user, "");
        assert_eq!(pwd, None);
        // Scoped roundtrip via the same helpers the transport uses.
        let path = default_user_mail_secret_path(&dir, "priya");
        store_secret_scoped(&path, "pw", "priya").unwrap();
        assert_eq!(load_secret_scoped(&path, "priya").unwrap(), Some("pw".to_owned()));
    }

    // ---- custom CA ----

    #[test]
    fn ca_missing_or_corrupt_pem_fails_closed_valid_pem_ok() {
        let dir = temp_dir("ca");
        let mut cfg = test_cfg();
        let transport_with = |cfg: RingMailConfig| {
            LettreTransport::new(cfg, dir.join("x.secret")).with_store_and_data_dir(None, dir.clone())
        };

        cfg.ca_cert_path = Some(dir.join("does-not-exist.pem"));
        assert!(transport_with(cfg.clone()).build_tls_params("smtp.example").is_err());

        let bad = dir.join("bad.pem");
        std::fs::write(&bad, b"not a pem at all").unwrap();
        cfg.ca_cert_path = Some(bad);
        assert!(transport_with(cfg.clone()).build_tls_params("smtp.example").is_err());

        let good = dir.join("ca.pem");
        std::fs::write(&good, TEST_CA_PEM).unwrap();
        cfg.ca_cert_path = Some(good);
        assert!(transport_with(cfg).build_tls_params("smtp.example").is_ok());

        // No CA configured also builds (system roots).
        let mut cfg2 = test_cfg();
        cfg2.ca_cert_path = None;
        assert!(transport_with(cfg2).build_tls_params("smtp.example").is_ok());
    }

    // ---- Mailpit defense-in-depth predicate ----

    #[test]
    fn mailpit_match_predicate_scopes_by_account_address() {
        let email = "priya@maos.local";
        assert!(mailpit_matches_account("Priya <priya@maos.local>", &[], &[], email));
        assert!(mailpit_matches_account("x@other.local", &["priya@maos.local".to_string()], &[], email));
        assert!(mailpit_matches_account("x@other.local", &[], &["PRIYA@MAOS.LOCAL".to_string()], email));
        assert!(!mailpit_matches_account("rahul@maos.local", &["rahul@maos.local".to_string()], &[], email));
        assert!(!mailpit_matches_account("", &[], &[], email));
    }

    // ---- time math for relay backoff ----

    #[test]
    fn add_seconds_rfc3339_rollovers() {
        assert_eq!(add_seconds_rfc3339("2026-01-01T00:00:00Z", 90).unwrap(), "2026-01-01T00:01:30Z");
        assert_eq!(add_seconds_rfc3339("2026-01-31T00:00:00Z", 86_400).unwrap(), "2026-02-01T00:00:00Z");
        assert_eq!(add_seconds_rfc3339("2028-02-28T00:00:00Z", 86_400).unwrap(), "2028-02-29T00:00:00Z");
        assert_eq!(add_seconds_rfc3339("2026-12-31T23:59:30Z", 60).unwrap(), "2027-01-01T00:00:30Z");
        assert!(add_seconds_rfc3339("not-a-time", 1).is_err());
    }

    // ---- Hybrid backend ----

    fn hybrid_env(label: &str, cfg: RingMailConfig) -> (HybridMailBackend, Arc<RingStore>, PathBuf) {
        let dir = temp_dir(label);
        let store = open_test_store(&dir);
        store
            .upsert_mail_account("priya", "priya@maos.local", "Priya", "priya", true)
            .unwrap();
        store
            .upsert_mail_account("rahul", "rahul@maos.local", "Rahul", "rahul", true)
            .unwrap();
        (HybridMailBackend::new(store.clone(), cfg, dir.clone()), store, dir)
    }

    fn outgoing(from: &str, to: &[&str], subject: &str) -> OutgoingMail {
        OutgoingMail {
            from: from.to_owned(),
            to: to.iter().map(|s| s.to_string()).collect(),
            cc: Vec::new(),
            subject: subject.to_owned(),
            body: "body text".to_owned(),
            attachments: Vec::new(),
            in_reply_to: None,
        }
    }

    #[tokio::test]
    async fn hybrid_local_only_send_never_dials_smtp() {
        let mut cfg = test_cfg();
        cfg.smtp_port = 1; // nothing listens here; a dial would fail fast
        let (hybrid, store, _dir) = hybrid_env("hybrid_local", cfg);
        let msg = outgoing("priya@maos.local", &["rahul@maos.local"], "Local only");
        let id = hybrid.send(&MailCaller::new("priya", false), &msg).await.unwrap();
        assert!(id.starts_with('<'));
        assert_eq!(store.count_mail_messages("rahul").unwrap(), 1);
        assert_eq!(store.count_mail_messages("priya").unwrap(), 1);
    }

    #[tokio::test]
    async fn hybrid_unknown_local_recipient_fails_closed() {
        let (hybrid, store, _dir) = hybrid_env("hybrid_unknown", test_cfg());
        let msg = outgoing("priya@maos.local", &["ghost@maos.local"], "Boo");
        let err = hybrid.send(&MailCaller::new("priya", false), &msg).await.unwrap_err();
        assert_eq!(err.code, "mail_policy");
        assert_eq!(store.count_mail_messages("priya").unwrap(), 0);
    }

    #[tokio::test]
    async fn hybrid_external_recipient_attempts_smtp_and_keeps_sent_copy() {
        let mut cfg = test_cfg();
        cfg.smtp_port = 1;
        cfg.allowed_recipient_domains = vec!["vendor.example".to_owned(), "maos.local".to_owned()];
        let (hybrid, store, _dir) = hybrid_env("hybrid_smtp", cfg);
        let msg = outgoing("priya@maos.local", &["partner@vendor.example"], "Vendor");
        let res = hybrid.send(&MailCaller::new("priya", false), &msg).await;
        assert!(res.is_err(), "closed SMTP port must surface a send error, got {res:?}");
        assert_eq!(store.count_mail_messages("priya").unwrap(), 1);
    }

    async fn spawn_http_capture() -> (u16, Arc<StdMutex<Option<String>>>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let captured = Arc::new(StdMutex::new(None));
        let captured2 = Arc::clone(&captured);
        let handle = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read headers, then body per content-length (best effort, 3s cap).
                let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
                loop {
                    match tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk)).await {
                        Ok(Ok(0)) => break,
                        Ok(Ok(n)) => {
                            buf.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&buf);
                            if let Some(headers_end) = text.find("\r\n\r\n") {
                                let mut len: usize = 0;
                                for line in text[..headers_end].lines() {
                                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                        len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                                if buf.len() >= headers_end + 4 + len {
                                    break;
                                }
                            }
                            if tokio::time::Instant::now() > deadline {
                                break;
                            }
                        }
                        Ok(Err(_)) => break,
                        Err(_) => break,
                    }
                }
                *captured2.lock().unwrap() = Some(String::from_utf8_lossy(&buf).into_owned());
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
            }
        });
        (port, captured, handle)
    }

    #[tokio::test]
    async fn hybrid_peer_relay_posts_signed_envelope() {
        let (port, captured, server) = spawn_http_capture().await;
        let mut cfg = test_cfg();
        cfg.relay_enabled = true;
        cfg.peers = vec![RingMailPeerConfig {
            peer_id: "pc2".to_owned(),
            name: "Front desk".to_owned(),
            base_url: format!("http://127.0.0.1:{port}"),
            cidr: IpCidr::parse("127.0.0.0/8").unwrap(),
            ca_cert_path: None,
            tls_fingerprint: None,
            domain: "peer.local".to_owned(),
            enabled: true,
        }];
        let (hybrid, store, dir) = hybrid_env("hybrid_peer", cfg);
        let secret_path = default_user_mail_secret_path(&dir, "peer:pc2");
        store_secret_scoped(&secret_path, "peer-secret-value-0123456789", "peer:pc2").unwrap();

        let msg = outgoing("priya@maos.local", &["bob@peer.local"], "Peer hello");
        let id = hybrid.send(&MailCaller::new("priya", false), &msg).await.unwrap();
        assert!(id.starts_with('<'));
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;

        let raw = captured.lock().unwrap().clone().expect("peer server must receive POST");
        assert!(raw.starts_with("POST /api/ring/mail/relay"), "request line: {}", raw.lines().next().unwrap_or(""));
        let body_start = raw.find("\r\n\r\n").unwrap() + 4;
        let body = &raw[body_start..];
        let envelope: crate::ring_mail_relay::PeerRelayEnvelope =
            serde_json::from_str(body).unwrap();
        assert_eq!(envelope.author_user_id, "priya");
        assert_eq!(envelope.to[0], "bob@peer.local");
        assert!(!envelope.idempotency_key.is_empty());
        let peer_hdr = raw
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("x-maos-peer-id:"))
            .unwrap();
        assert_eq!(peer_hdr.split(':').nth(1).unwrap().trim(), "pc2");
        let sig_line = raw
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("x-maos-signature:"))
            .unwrap();
        let sig = sig_line.split(':').nth(1).unwrap().trim();
        let expected = crate::ring_mail_relay::sign_relay(
            &crate::ring_mail_relay::peer_key_bytes("peer-secret-value-0123456789"),
            &envelope,
        );
        assert_eq!(sig, expected);
        // Delivered live: nothing queued for retry.
        assert!(store.due_relays("2999-01-01T00:00:00Z", 10).unwrap().is_empty());
        assert_eq!(store.count_mail_messages("priya").unwrap(), 1);
    }

    #[tokio::test]
    async fn hybrid_peer_offline_enqueues_for_retry() {
        let mut cfg = test_cfg();
        cfg.relay_enabled = true;
        // Port 1 on loopback: connection refused immediately.
        cfg.peers = vec![RingMailPeerConfig {
            peer_id: "pc2".to_owned(),
            name: "Front desk".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            cidr: IpCidr::parse("127.0.0.0/8").unwrap(),
            ca_cert_path: None,
            tls_fingerprint: None,
            domain: "peer.local".to_owned(),
            enabled: true,
        }];
        let (hybrid, store, dir) = hybrid_env("hybrid_offline", cfg);
        let secret_path = default_user_mail_secret_path(&dir, "peer:pc2");
        store_secret_scoped(&secret_path, "peer-secret-value-0123456789", "peer:pc2").unwrap();

        let msg = outgoing("priya@maos.local", &["bob@peer.local"], "Peer hello");
        // Local step succeeds; peer failure becomes a queued retry, not an error.
        hybrid.send(&MailCaller::new("priya", false), &msg).await.unwrap();
        let due = store.due_relays("2999-01-01T00:00:00Z", 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].peer_id, "pc2");
        assert_eq!(due[0].state, "queued");
    }

    #[tokio::test]
    async fn hybrid_reader_delegates_to_local_store_only() {
        let (hybrid, _store, _dir) = hybrid_env("hybrid_reader", test_cfg());
        let msg = outgoing("priya@maos.local", &["rahul@maos.local"], "Reader check");
        hybrid.send(&MailCaller::new("priya", false), &msg).await.unwrap();
        let items = hybrid
            .search(
                &MailCaller::new("rahul", false),
                &MailSearchQuery { query: "Reader check".to_owned(), from: None, since: None, limit: 20 },
            )
            .await
            .unwrap();
        assert_eq!(items.len(), 1);
        let as_admin_other = hybrid
            .search(
                &MailCaller::new("mallory", true),
                &MailSearchQuery { query: "Reader check".to_owned(), from: None, since: None, limit: 20 },
            )
            .await
            .unwrap();
        assert!(as_admin_other.is_empty());
    }

    #[test]
    fn local_backend_is_constructible_from_store() {
        // Silence unused-import guard for the wrapper type used via Hybrid.
        let _ = std::mem::size_of::<LocalMailboxBackend>();
    }
}

