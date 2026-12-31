//! Omni shared core.
//!
//! One source of truth for local-first domain logic used by Desktop (Tauri),
//! Android (flutter_rust_bridge) and Web (wasm-bindgen).
//!
//! Feature flags:
//! - `sqlite` (default): SQLite repository layer with versioned migrations.
//! - `wasm`: wasm-bindgen exports for the pure logic (links, templates, HLC).

pub mod hlc;
pub mod templates;
pub mod wiki;

#[cfg(feature = "sqlite")]
pub mod api;
#[cfg(feature = "sqlite")]
pub mod db;
#[cfg(feature = "sqlite")]
pub use db::Db;

#[cfg(feature = "wasm")]
mod wasm;

/// Schema version of the SQLite database.
pub const SCHEMA_VERSION: i64 = 1;
