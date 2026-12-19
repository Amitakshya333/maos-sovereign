//! Owner + loopback guard for `/api/dive/*` (PLAN §4 "Who", CONTRACTS §4, test R4).
//!
//! Every Dive route requires **both**:
//! 1. `resolve_caller_from_token` returning `Caller::workstation_admin()`
//!    (the daemon session token — never a `ring_users` token), **and**
//! 2. a loopback peer (`ConnectInfo<SocketAddr>` with `ip().is_loopback()`).
//!
//! In `--lan` mode the daemon bearer token is distributed to LAN clients, so
//! the loopback peer check is the real guard. Required R4 cases:
//! - LAN + daemon token + non-loopback peer → `403`;
//! - `ring_users` token + loopback peer → `403`.
//!
//! Error envelope follows CONTRACTS §4:
//! `{ "error": { "code": string, "message": string } }`.

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use sovereign_kb::vault::{Caller, UserStore};
use std::net::{IpAddr, SocketAddr};

use crate::server::{resolve_caller_from_token, AppState};

/// Why a Dive request was rejected at the auth layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiveAuthReject {
    /// No bearer token presented, or the token resolves to nobody.
    Unauthorized,
    /// No peer address on the request (fail closed: the daemon always sets it).
    MissingPeer,
    /// Peer is not loopback (LAN client, even with the daemon token).
    NonLoopback,
    /// Token resolves to a non-owner caller (e.g. a `ring_users` token).
    NotOwner,
}

impl DiveAuthReject {
    fn status_and_code(self) -> (StatusCode, &'static str, &'static str) {
        match self {
            DiveAuthReject::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "dive_unauthorized",
                "missing or unknown bearer token",
            ),
            DiveAuthReject::MissingPeer => (
                StatusCode::FORBIDDEN,
                "dive_forbidden_peer",
                "missing peer address",
            ),
            DiveAuthReject::NonLoopback => (
                StatusCode::FORBIDDEN,
                "dive_forbidden_peer",
                "dive routes require a loopback peer",
            ),
            DiveAuthReject::NotOwner => (
                StatusCode::FORBIDDEN,
                "dive_forbidden_owner",
                "dive routes require the workstation owner",
            ),
        }
    }

    fn into_response(self) -> Response {
        let (status, code, message) = self.status_and_code();
        (
            status,
            Json(json!({ "error": { "code": code, "message": message } })),
        )
            .into_response()
    }
}

/// Pure R4 decision: owner token **and** loopback peer, else reject.
///
/// `peer` is the `ConnectInfo<SocketAddr>` peer address (`None` fails
/// closed). `bearer` is the raw `Authorization` header value.
pub fn check_dive_owner(
    users: &UserStore,
    daemon_token: &str,
    peer: Option<SocketAddr>,
    bearer: Option<&str>,
) -> Result<Caller, DiveAuthReject> {
    // The loopback check runs first: it is the real guard in `--lan` mode,
    // where the daemon token is distributed to LAN clients (CONTRACTS §4).
    let Some(peer) = peer else {
        return Err(DiveAuthReject::MissingPeer);
    };
    if !is_loopback_peer(peer.ip()) {
        return Err(DiveAuthReject::NonLoopback);
    }
    let provided = bearer
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    match resolve_caller_from_token(users, daemon_token, provided) {
        Some(caller) if caller == Caller::workstation_admin() => Ok(caller),
        Some(_) => Err(DiveAuthReject::NotOwner),
        None => Err(DiveAuthReject::Unauthorized),
    }
}

/// Loopback test that also accepts IPv4-mapped IPv6 loopback (`::ffff:127.0.0.1`)
/// from dual-stack listeners. Everything else must be an exact loopback address.
fn is_loopback_peer(ip: IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
        IpAddr::V4(_) => false,
    }
}

/// Axum middleware enforcing [`check_dive_owner`] on Dive routes.
///
/// Layer with `middleware::from_fn_with_state(state, require_dive_owner)`.
/// The resolved owner `Caller` is (re-)inserted into request extensions.
pub async fn require_dive_owner(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let bearer = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    match check_dive_owner(&state.users, &state.token, peer, bearer) {
        Ok(caller) => {
            req.extensions_mut().insert(caller);
            next.run(req).await
        }
        Err(reject) => reject.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_kb::vault::NewUser;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_users() -> (UserStore, std::path::PathBuf) {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "maos_dive_auth_test_{}_{}",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = UserStore::open(dir.join("ring.sqlite")).unwrap();
        let user = NewUser::new(
            "ring_bob",
            "Bob",
            vec!["users".to_owned()],
            vec!["internal".to_owned()],
            "bob-ring-token-123",
        )
        .unwrap();
        store.add_user(&user).unwrap();
        (store, dir)
    }

    fn sock(ip: &str) -> Option<SocketAddr> {
        let addr: IpAddr = ip.parse().unwrap();
        Some(SocketAddr::new(addr, 53421))
    }

    const DAEMON_TOKEN: &str = "daemon-session-token-abc";

    fn bearer(token: &str) -> Option<String> {
        Some(format!("Bearer {token}"))
    }

    #[test]
    fn r4_owner_token_plus_loopback_is_allowed() {
        let (users, _dir) = test_users();
        for loopback in ["127.0.0.1", "::1"] {
            let out = check_dive_owner(
                &users,
                DAEMON_TOKEN,
                sock(loopback),
                bearer(DAEMON_TOKEN).as_deref(),
            );
            assert_eq!(out, Ok(Caller::workstation_admin()), "{loopback}");
        }
    }

    #[test]
    fn r4_lan_daemon_token_non_loopback_is_403() {
        let (users, _dir) = test_users();
        for lan in ["192.168.1.20", "10.9.0.4", "172.16.0.9", "8.8.8.8"] {
            let out = check_dive_owner(
                &users,
                DAEMON_TOKEN,
                sock(lan),
                bearer(DAEMON_TOKEN).as_deref(),
            );
            assert_eq!(out, Err(DiveAuthReject::NonLoopback), "{lan}");
        }
    }

    #[test]
    fn r4_ring_user_token_on_loopback_is_403() {
        let (users, _dir) = test_users();
        let out = check_dive_owner(
            &users,
            DAEMON_TOKEN,
            sock("127.0.0.1"),
            bearer("bob-ring-token-123").as_deref(),
        );
        assert_eq!(out, Err(DiveAuthReject::NotOwner));
    }

    #[test]
    fn r4_unknown_token_is_401_and_missing_peer_is_403() {
        let (users, _dir) = test_users();
        let out = check_dive_owner(
            &users,
            DAEMON_TOKEN,
            sock("127.0.0.1"),
            bearer("no-such-token").as_deref(),
        );
        assert_eq!(out, Err(DiveAuthReject::Unauthorized));
        let out = check_dive_owner(&users, DAEMON_TOKEN, sock("127.0.0.1"), None);
        assert_eq!(out, Err(DiveAuthReject::Unauthorized));
        let out = check_dive_owner(&users, DAEMON_TOKEN, None, bearer(DAEMON_TOKEN).as_deref());
        assert_eq!(out, Err(DiveAuthReject::MissingPeer));
    }

    #[test]
    fn r4_reject_envelope_matches_contracts() {
        let resp = DiveAuthReject::NonLoopback.into_response();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let resp = DiveAuthReject::NotOwner.into_response();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let resp = DiveAuthReject::Unauthorized.into_response();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
}
