use crate::config::{IpCidr, RingMailConfig};
use lettre::message::{header::ContentType, Attachment, Mailbox, Message, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde::Deserialize;
use sovereign_agent::ring::{
    parse_strict_email_address, verify_and_read_attachment_bytes, MailAttachmentInfo, MailFuture,
    MailMessage, MailReader, MailSearchItem, MailSearchQuery, MailTransport, OutgoingMail,
    RingError, RingResult,
};
use sovereign_llm::{ChildProcessGuard, ShaCacheStore};
use sovereign_safety::load_secret;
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

pub fn resolve_and_check_host_cidrs(
    host: &str,
    port: u16,
    allowed: &[IpCidr],
) -> RingResult<SocketAddr> {
    let addrs = resolve_checked_addrs(host, port, allowed)?;
    Ok(addrs[0])
}

fn resolve_checked_addrs(host: &str, port: u16, allowed: &[IpCidr]) -> RingResult<Vec<SocketAddr>> {
    if allowed.is_empty() {
        return Err(RingError::new(
            "mail_policy",
            format!("host '{host}' rejected: allowed_host_cidrs is empty"),
        ));
    }

    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if allowed.iter().any(|c| c.contains(ip)) {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        return Err(RingError::new(
            "mail_policy",
            format!("host '{host}' ({ip}) is outside allowed_host_cidrs"),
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
        if !allowed.iter().any(|c| c.contains(sa.ip())) {
            return Err(RingError::new(
                "mail_policy",
                format!(
                    "mail host '{host}' resolved to {} outside allowed_host_cidrs",
                    sa.ip()
                ),
            ));
        }
    }
    Ok(addrs)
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
    _supervisor: Option<Arc<MailpitSupervisor>>,
}

impl LettreTransport {
    pub fn new(cfg: RingMailConfig, secret_path: PathBuf) -> Self {
        Self {
            cfg,
            secret_path,
            _supervisor: None,
        }
    }

    pub fn with_supervisor(mut self, supervisor: Option<Arc<MailpitSupervisor>>) -> Self {
        self._supervisor = supervisor;
        self
    }

    fn load_optional_password(&self) -> RingResult<Option<String>> {
        if self.cfg.smtp_username.trim().is_empty() {
            return Ok(None);
        }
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
        Ok(Some(pwd))
    }
}

impl MailTransport for LettreTransport {
    fn smtp_host(&self) -> &str {
        &self.cfg.smtp_host
    }

    fn check_credentials(&self) -> RingResult<()> {
        let _ = self.load_optional_password()?;
        Ok(())
    }

    fn send<'a>(&'a self, msg: &'a OutgoingMail) -> MailFuture<'a, String> {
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

            let resolved = resolve_and_check_host_cidrs(
                &self.cfg.smtp_host,
                self.cfg.smtp_port,
                &self.cfg.allowed_host_cidrs,
            )?;

            if self.cfg.smtp_tls == "none" && !resolved.ip().is_loopback() {
                return Err(RingError::new(
                    "mail_policy",
                    "smtp_tls 'none' is only permitted for loopback addresses",
                ));
            }

            let password = self.load_optional_password()?;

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
                    let tls_params =
                        TlsParameters::new(self.cfg.smtp_host.clone()).map_err(|e| {
                            RingError::new("mail_send_failed", format!("TLS parameter error: {e}"))
                        })?;
                    transport_builder.tls(Tls::Required(tls_params))
                }
                "tls" => {
                    let tls_params =
                        TlsParameters::new(self.cfg.smtp_host.clone()).map_err(|e| {
                            RingError::new("mail_send_failed", format!("TLS parameter error: {e}"))
                        })?;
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
                transport_builder = transport_builder
                    .credentials(Credentials::new(self.cfg.smtp_username.clone(), pwd));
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
    _supervisor: Option<Arc<MailpitSupervisor>>,
}

impl MailpitReader {
    pub fn new(cfg: RingMailConfig) -> RingResult<Self> {
        Ok(Self {
            cfg,
            _supervisor: None,
        })
    }

    pub fn with_supervisor(mut self, supervisor: Option<Arc<MailpitSupervisor>>) -> Self {
        self._supervisor = supervisor;
        self
    }

    fn build_pinned_client(&self) -> RingResult<reqwest::Client> {
        let (host, port) = extract_url_host_and_port(&self.cfg.mailpit_api).ok_or_else(|| {
            RingError::new(
                "mail_policy",
                format!("invalid mailpit_api URL '{}'", self.cfg.mailpit_api),
            )
        })?;
        let host_clean = host.trim().trim_start_matches('[').trim_end_matches(']');
        let addrs = resolve_checked_addrs(host_clean, port, &self.cfg.allowed_host_cidrs)?;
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

impl MailReader for MailpitReader {
    fn search<'a>(&'a self, query: &'a MailSearchQuery) -> MailFuture<'a, Vec<MailSearchItem>> {
        Box::pin(async move {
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

    fn read<'a>(&'a self, backend_id: &'a str) -> MailFuture<'a, MailMessage> {
        Box::pin(async move {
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
