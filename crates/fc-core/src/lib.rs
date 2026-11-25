//! FriendlyCode core.
//!
//! Modules and boundaries (see docs/architecture/overview.md §4):
//! - [`contract`]: versioned DTOs crossing the Rust<->TS boundary.
//! - [`error`]: unified error/diagnostic format.
//! - [`identity`]: stable node identity (UUIDv5 over canonical keys).
//! - [`hash`]: content fingerprinting.
//! - [`workspace`]: workspace discovery and safe path handling.
//! - [`ignore`]: ignore rules for scanning.
//! - [`storage`]: SQLite repository + migrations (derived, rebuildable index).

pub mod contract;
pub mod error;
pub mod hash;
pub mod identity;
pub mod ignore;
pub mod storage;
pub mod workspace;

/// Contract/schema version negotiated between core and UI.
pub const CONTRACT_VERSION: u32 = 1;
