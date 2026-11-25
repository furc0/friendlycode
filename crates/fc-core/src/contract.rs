//! Versioned DTO contracts crossing the Rust core <-> TypeScript UI boundary.
//!
//! Rules (docs/architecture/data-model.md):
//! - Every DTO is `snake_case` on the wire and carries `contract_version`.
//! - Identity is a UUID string derived from a canonical key, never a path+line.
//! - Facts (source-derived) and assertions (semantic) keep separate status enums.

use serde::{Deserialize, Serialize};

use crate::CONTRACT_VERSION;

/// Marker trait for DTOs that must embed the contract version.
pub trait Versioned {
    fn version(&self) -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Workspace,
    Directory,
    File,
    Module,
    Function,
    Method,
    Class,
    Interface,
    Trait,
    Enum,
    TypeAlias,
    Constant,
    Variable,
    Field,
    Parameter,
    Macro,
    UiComponent,
    Event,
    State,
    ApiEndpoint,
    Asset,
    Configuration,
    Test,
    Feature,
    Workflow,
    WorkflowStep,
    Constraint,
    ExternalDependency,
}

/// Lifecycle of a source-derived fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FactState {
    #[default]
    Current,
    Stale,
    Unresolved,
    Removed,
}

/// Verification state of a semantic assertion (never mixed with FactState).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerificationState {
    #[default]
    Proposed,
    Confirmed,
    Rejected,
    Superseded,
}

/// Where a fact came from. Never collapse these in UI or API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Parser,
    Compiler,
    LanguageServer,
    RuntimeTrace,
    Metadata,
    Human,
    AiProposal,
}

/// Typed edge categories (data-model.md §5). Direction and allowed endpoint
/// kinds are documented in the edge registry below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EdgeType {
    // Structural
    Contains,
    Defines,
    MemberOf,
    Imports,
    Extends,
    Implements,
    DependsOnPackage,
    // Technical
    Calls,
    References,
    Reads,
    Writes,
    UsesType,
    Emits,
    SubscribesTo,
    Renders,
    Tests,
    Overrides,
    PassesAsCallback,
    Registers,
    Configures,
    // Semantic
    PartOf,
    Requires,
    MustBeCompatibleWith,
    Protects,
    AlternativeTo,
    ImplementsFeature,
    ConstrainedBy,
    // Workflow
    HasStep,
    NextStep,
    Triggers,
    BranchesTo,
    Starts,
    Finishes,
}

/// Byte/line range evidence in a source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRange {
    pub start_byte: u64,
    pub end_byte: u64,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceDto {
    pub id: String,
    pub edge_id: String,
    pub origin: Origin,
    pub file_id: Option<String>,
    pub range: Option<SourceRange>,
    pub detail: Option<String>,
    pub source_hash: Option<String>,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDto {
    pub id: String,
    pub kind: NodeKind,
    pub canonical_key: String,
    pub name: String,
    pub qualified_name: String,
    pub workspace_id: String,
    pub file_id: Option<String>,
    pub parent_id: Option<String>,
    pub language: Option<String>,
    pub source_range: Option<SourceRange>,
    pub signature: Option<String>,
    pub content_hash: Option<String>,
    pub extractor_version: Option<String>,
    pub lifecycle_state: FactState,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeDto {
    pub id: String,
    pub source_id: String,
    pub target_id: String,
    pub edge_type: EdgeType,
    pub origin: Origin,
    pub fact_state: FactState,
    pub verification: Option<VerificationState>,
    pub extractor_version: Option<String>,
    pub evidence: Vec<EvidenceDto>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Commands (UI -> core)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenWorkspace {
    pub contract_version: u32,
    pub path: String,
}

impl OpenWorkspace {
    pub fn new(path: impl Into<String>) -> Self {
        Self { contract_version: CONTRACT_VERSION, path: path.into() }
    }
}

impl Versioned for OpenWorkspace {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub contract_version: u32,
    pub text: String,
    pub kinds: Vec<NodeKind>,
    pub limit: u32,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            text: text.into(),
            kinds: Vec::new(),
            limit: 50,
        }
    }
}

impl Versioned for SearchQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeighborhoodQuery {
    pub contract_version: u32,
    pub node_id: String,
    pub depth: u32,
    pub edge_types: Vec<EdgeType>,
    pub limit: u32,
}

impl Versioned for NeighborhoodQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

// ---------------------------------------------------------------------------
// Responses & events (core -> UI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub workspace_id: String,
    pub root: String,
    pub name: String,
    pub indexed_commit: Option<String>,
    pub schema_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub node: NodeDto,
    pub score: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Neighborhood {
    pub root_id: String,
    pub nodes: Vec<NodeDto>,
    pub edges: Vec<EdgeDto>,
    pub truncated: bool,
}

/// Progress/cancellation events emitted by long-running operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IndexEvent {
    ScanStarted {
        workspace_id: String,
        total_files: u64,
    },
    FileIndexed {
        workspace_id: String,
        path: String,
        done: u64,
        total: u64,
    },
    FileFailed {
        workspace_id: String,
        path: String,
        error: String,
    },
    IndexFinished {
        workspace_id: String,
        run_id: String,
        indexed: u64,
        failed: u64,
        duration_ms: u64,
    },
    IndexCancelled {
        workspace_id: String,
        run_id: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dto_roundtrips_snake_case() {
        let q = OpenWorkspace::new("C:/game");
        let json = serde_json::to_string(&q).unwrap();
        assert!(json.contains("\"contract_version\":1"));
        let back: OpenWorkspace = serde_json::from_str(&json).unwrap();
        assert_eq!(q, back);
    }

    #[test]
    fn edge_type_is_screaming_snake() {
        assert_eq!(
            serde_json::to_string(&EdgeType::PassesAsCallback).unwrap(),
            "\"PASSES_AS_CALLBACK\""
        );
    }

    #[test]
    fn fact_and_verification_states_are_distinct_enums() {
        // Same word "unresolved" exists only in FactState; verification uses
        // proposed/confirmed/rejected/superseded (data-model.md §7).
        assert_eq!(serde_json::to_string(&FactState::Unresolved).unwrap(), "\"unresolved\"");
        assert_eq!(
            serde_json::to_string(&VerificationState::Proposed).unwrap(),
            "\"proposed\""
        );
        assert!(serde_json::from_str::<VerificationState>("\"unresolved\"").is_err());
    }
}
