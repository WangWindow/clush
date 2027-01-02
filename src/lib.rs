//! clush: a proxy manager for the Linux terminal with clap CLI and ratatui TUI.
//!
//! The crate is split into a library (testable core logic) and a small binary.
//! External side effects are limited to the configured data directory, the
//! mihomo child process, and (optionally) GNOME proxy settings.

pub mod api;
pub mod auto_update;
pub mod cli;
pub mod config;
pub mod converter;
pub mod core;
pub mod engine;
pub mod geo;
pub mod http;
pub mod merge;
pub mod node_overrides;
pub mod overrides;
pub mod subscriptions;
pub mod system_proxy;
pub mod tui;
pub mod util;

pub use config::{APP_VERSION, AppConfig, Paths, ProxyMode};
pub use engine::Engine;
