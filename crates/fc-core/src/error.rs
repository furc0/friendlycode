//! Unified error and diagnostic format (roadmap Phase 1).

use serde::{Deserialize, Serialize};

/// Machine-readable error codes. Stable across releases: never renumber,
/// only add.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    WorkspaceNotFound,
    WorkspaceNotDirectory,
    PathOutsideWorkspace,
    PathTraversal,
    PermissionDenied,
    Storage,
    Migration,
    ContractVersionMismatch,
    NotFound,
    Parse,
    Internal,
}

/// A diagnostic message safe to show in UI and log (never contains source
/// contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: ErrorCode,
    pub message: String,
    pub path: Option<String>,
    pub retryable: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("workspace not found: {path}")]
    WorkspaceNotFound { path: String },
    #[error("workspace path is not a directory: {path}")]
    WorkspaceNotDirectory { path: String },
    #[error("path escapes the selected workspace: {path}")]
    PathOutsideWorkspace { path: String },
    #[error("permission denied: {path}")]
    PermissionDenied { path: String },
    #[error("storage error: {0}")]
    Storage(String),
    #[error("migration error: {0}")]
    Migration(String),
    #[error("contract version mismatch: core={core}, request={request}")]
    ContractVersionMismatch { core: u32, request: u32 },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("internal: {0}")]
    Internal(String),
}

impl CoreError {
    pub fn diagnostic(&self) -> Diagnostic {
        let (code, retryable) = match self {
            CoreError::WorkspaceNotFound { .. } => (ErrorCode::WorkspaceNotFound, false),
            CoreError::WorkspaceNotDirectory { .. } => (ErrorCode::WorkspaceNotDirectory, false),
            CoreError::PathOutsideWorkspace { .. } => (ErrorCode::PathTraversal, false),
            CoreError::PermissionDenied { .. } => (ErrorCode::PermissionDenied, false),
            CoreError::Storage(_) => (ErrorCode::Storage, true),
            CoreError::Migration(_) => (ErrorCode::Migration, false),
            CoreError::ContractVersionMismatch { .. } => {
                (ErrorCode::ContractVersionMismatch, false)
            }
            CoreError::NotFound(_) => (ErrorCode::NotFound, false),
            CoreError::Parse(_) => (ErrorCode::Parse, true),
            CoreError::Internal(_) => (ErrorCode::Internal, true),
        };
        Diagnostic {
            code,
            message: self.to_string(),
            path: match self {
                CoreError::WorkspaceNotFound { path }
                | CoreError::WorkspaceNotDirectory { path }
                | CoreError::PathOutsideWorkspace { path }
                | CoreError::PermissionDenied { path } => Some(path.clone()),
                _ => None,
            },
            retryable,
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError::Storage(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_carry_path_and_retry_flag() {
        let e = CoreError::PathOutsideWorkspace { path: "C:/windows".into() };
        let d = e.diagnostic();
        assert_eq!(d.code, ErrorCode::PathTraversal);
        assert_eq!(d.path.as_deref(), Some("C:/windows"));
        assert!(!d.retryable);
    }
}
