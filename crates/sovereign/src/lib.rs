#![forbid(unsafe_code)]

//! MAOS Sovereign daemon, CLI wiring, and HTTP/SSE runtime.

pub mod audit;
pub mod bots;
pub mod cli_output;
pub mod workspace_cli;
pub mod vault_cli;
pub mod core_cli;
pub mod code_cli;
pub mod code_api;
pub mod config;
pub mod daemon_client;
pub mod dive_api;
pub mod dive_cli;
pub mod dive_auth;
pub mod ring_api;
pub mod ring_cli;
pub mod ring_extract;
pub mod ring_mail;
pub mod ring_mail_relay;
pub mod server;
pub mod services;
pub mod status_cli;
pub mod terminal_prefs;
pub mod tts;
pub mod tts_g2p;
pub mod tui;
pub mod vault_api;
pub mod voice;
