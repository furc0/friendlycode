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
// Phase 3 navigation queries
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFilesQuery {
    pub contract_version: u32,
    pub workspace_id: String,
}

impl Versioned for ListFilesQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildrenQuery {
    pub contract_version: u32,
    pub parent_id: String,
    pub limit: u32,
}

impl Versioned for ChildrenQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDetailQuery {
    pub contract_version: u32,
    pub node_id: String,
    /// Max incoming/outgoing edges per direction (graph size limit).
    pub limit: u32,
}

impl Versioned for NodeDetailQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSnippetQuery {
    pub contract_version: u32,
    pub node_id: String,
}

/// File-centered graph request: symbols of one file and all their edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileGraphQuery {
    pub contract_version: u32,
    pub file_id: String,
    /// Max edges returned (graph size limit; 0 -> core default).
    pub limit: u32,
}

impl FileGraphQuery {
    pub fn new(file_id: impl Into<String>) -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            file_id: file_id.into(),
            limit: 100,
        }
    }
}

impl Versioned for FileGraphQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

impl Versioned for SourceSnippetQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

// ---------------------------------------------------------------------------
// Responses & events (core -> UI)
// ---------------------------------------------------------------------------

/// A file row for the project/file hierarchy panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub id: String,
    pub workspace_id: String,
    /// Repo-relative normalized path (forward slashes).
    pub rel_path: String,
    pub name: String,
    pub language: Option<String>,
    pub content_hash: String,
    pub lifecycle_state: FactState,
    /// Number of current symbol nodes declared in this file.
    pub symbol_count: u64,
    pub updated_at: String,
}

/// Full inspection payload for the node detail panel (Phase 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDetail {
    pub node: NodeDto,
    /// File the node is located in (None for workspace/module nodes).
    pub file: Option<FileEntry>,
    /// User note attached to the node (None when no note exists).
    pub note: Option<NodeNote>,
    /// Edges pointing at the node (callers, tests, …) with evidence.
    pub incoming: Vec<EdgeDto>,
    /// Edges leaving the node (callees, contains, …) with evidence.
    pub outgoing: Vec<EdgeDto>,
    /// True when either direction hit the limit.
    pub truncated: bool,
    /// Best-known source location for "open in editor".
    pub location: Option<EditorTarget>,
}

/// Where to open in an external editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorTarget {
    /// Absolute path validated to stay inside the workspace root.
    pub path: String,
    pub line: u32,
}

/// Transient source view — raw code is NEVER stored in the database
/// (data-model.md invariant); it is read from disk on demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSnippet {
    pub node_id: String,
    pub rel_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
    /// True when the on-disk hash differs from the indexed hash (stale view).
    pub modified_since_index: bool,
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

/// File-centered subgraph: the file node, its symbols, every edge touching
/// those symbols (incoming and outgoing), and the external endpoints of
/// those edges. `truncated` = more edges existed beyond the limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileGraphResult {
    pub nodes: Vec<NodeDto>,
    pub edges: Vec<EdgeDto>,
    pub truncated: bool,
}

/// App-level settings (contract v3): AST indexing toggle and auto-refresh
/// (file-watcher) toggle. Persisted in the `app_settings` KV table; the
/// defaults apply when no rows exist yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub contract_version: u32,
    /// When false, indexing stores only file nodes (no parser symbols/edges).
    pub ast_index: bool,
    /// When true, a file-watcher triggers incremental rescans on disk edits.
    pub auto_refresh: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            ast_index: false,
            auto_refresh: true,
        }
    }
}

impl Versioned for AppSettings {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// User note attached to a graph node (contract v4, migration 0004).
/// One note per node; the body is plain text (Obsidian-style).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeNote {
    pub node_id: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Read the note of one node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeNoteQuery {
    pub contract_version: u32,
    pub node_id: String,
}

impl Versioned for NodeNoteQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Create/update the note of one node. Blank body deletes the note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetNodeNote {
    pub contract_version: u32,
    pub node_id: String,
    pub body: String,
}

impl SetNodeNote {
    pub fn new(node_id: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            node_id: node_id.into(),
            body: body.into(),
        }
    }
}

impl Versioned for SetNodeNote {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// How out-of-date the index is compared with the files on disk
/// (contract v4 addition, migration 0005). Cheap probe: mtime+size first,
/// content hash only for files whose mtime moved. `changed + removed` > 0
/// means the graph is stale and a re-index is recommended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalenessReport {
    pub contract_version: u32,
    /// Indexed files whose on-disk mtime/size moved since the last scan.
    pub changed: u32,
    /// Indexed files that no longer exist on disk.
    pub removed: u32,
    /// Files on disk that the index does not know yet (new since last scan).
    pub new_files: u32,
    /// Files whose mtime moved but content hash matches (touch/checkout).
    pub touched: u32,
    /// Total files currently in the index (non-removed).
    pub indexed_total: u32,
    /// Milliseconds the probe took.
    pub duration_ms: u64,
}

impl Default for StalenessReport {
    fn default() -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            changed: 0,
            removed: 0,
            new_files: 0,
            touched: 0,
            indexed_total: 0,
            duration_ms: 0,
        }
    }
}

impl Versioned for StalenessReport {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5, migration 0006)
// ---------------------------------------------------------------------------

/// A conversation thread where project agents (and the human) ask each other
/// questions about the codebase. Optionally anchored to the code node the
/// question is about; the anchor is cleared (SET NULL) when the node leaves
/// the index — the conversation itself is user data and survives re-indexing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentThread {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    /// Display name of the creator (agent or human).
    pub author: String,
    /// Optional code node the thread is about.
    pub node_id: Option<String>,
    /// `open` | `resolved`.
    pub state: String,
    /// Messages newer than the reader's `last_seen_at`.
    pub unread: u32,
    pub last_seen_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One message inside an agent thread (append-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub id: String,
    pub thread_id: String,
    pub author: String,
    /// `agent` | `human` — lets the UI style the human apart.
    pub author_kind: String,
    pub body: String,
    pub created_at: String,
}

/// A thread with its full transcript, oldest message first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentThreadDetail {
    pub contract_version: u32,
    pub thread: AgentThread,
    pub messages: Vec<AgentMessage>,
}

/// List threads of a workspace (most recently active first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAgentThreads {
    pub contract_version: u32,
    pub workspace_id: String,
}

impl ListAgentThreads {
    pub fn new(workspace_id: impl Into<String>) -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            workspace_id: workspace_id.into(),
        }
    }
}

impl Versioned for ListAgentThreads {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Open one thread (transcript + mark it seen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentThreadQuery {
    pub contract_version: u32,
    pub thread_id: String,
}

impl AgentThreadQuery {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            contract_version: CONTRACT_VERSION,
            thread_id: thread_id.into(),
        }
    }
}

impl Versioned for AgentThreadQuery {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Create a thread with its first message. `node_id` optionally anchors the
/// question to a code element; `author_kind` is `agent` (default) or `human`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAgentThread {
    pub contract_version: u32,
    pub workspace_id: String,
    pub title: String,
    pub author: String,
    #[serde(default)]
    pub author_kind: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    /// Body of the opening message.
    pub body: String,
}

impl Versioned for CreateAgentThread {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Append a reply to a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostAgentMessage {
    pub contract_version: u32,
    pub thread_id: String,
    pub author: String,
    #[serde(default)]
    pub author_kind: Option<String>,
    pub body: String,
}

impl Versioned for PostAgentMessage {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Change a thread's state (`open` | `resolved`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentThreadState {
    pub contract_version: u32,
    pub thread_id: String,
    pub state: String,
}

impl Versioned for SetAgentThreadState {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

// ---------------------------------------------------------------------------
// Agent presence (contract v6, migration 0007)
// ---------------------------------------------------------------------------

/// Default claim TTL in seconds (a crashed agent's claim expires and can be
/// taken over after this). Renew by claiming again with the same agent name.
pub const DEFAULT_CLAIM_TTL_SECS: i64 = 900;
/// Upper bound for a requested claim TTL.
pub const MAX_CLAIM_TTL_SECS: i64 = 3600;
/// An agent is "online" while its heartbeat is fresher than this.
pub const PRESENCE_TTL_SECS: i64 = 120;

/// One online agent: heartbeat + the files it currently claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresence {
    pub agent: String,
    /// Free-form role shown in the UI ("indexer", "tester", ...).
    pub role: Option<String>,
    /// `idle` | `editing` | `asking`.
    pub status: String,
    pub last_seen_at: String,
    /// Heartbeat fresher than PRESENCE_TTL_SECS.
    pub online: bool,
    /// Non-expired claims held by this agent.
    pub claims: Vec<AgentClaim>,
    /// Where the agent works right now: workspace-relative file (migration 0009).
    #[serde(default)]
    pub file: Option<String>,
    /// Line inside `file` (optional).
    #[serde(default)]
    pub line: Option<i64>,
    /// Symbol inside `file` (optional, free-form).
    #[serde(default)]
    pub symbol: Option<String>,
}

/// One entry of an agent's activity journal (migration 0009): what it did,
/// to which file, when. Append-only, capped per agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentActivity {
    pub id: i64,
    pub agent: String,
    /// Short action label: "claim" | "release" | "edit" | "read" | "note" | "ask" | ...
    pub action: String,
    /// Workspace-relative path the action touched (optional).
    pub path: Option<String>,
    pub line: Option<i64>,
    /// Free-form detail the agent gives.
    pub note: Option<String>,
    pub at: String,
}

/// A claim on one workspace-relative file path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentClaim {
    /// Normalized workspace-relative path (forward slashes, lowercase).
    pub path: String,
    pub agent: String,
    pub note: Option<String>,
    pub claimed_at: String,
    pub expires_at: String,
    /// Claim not yet expired.
    pub active: bool,
}

/// Result of `claim_file`: granted, or a conflict naming the current holder,
/// or a block imposed by another agent's verdict on a pending request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimOutcome {
    pub granted: bool,
    /// The claim row after the operation (held by `agent` when granted).
    pub claim: AgentClaim,
    /// When not granted: the active claim of another agent for this path.
    pub conflict: Option<AgentClaim>,
    /// When not granted because of a verdict: the binding request.
    #[serde(default)]
    pub blocked_by: Option<AgentRequest>,
    /// Human/agent-readable explanation (conflict holder, verdict, limits).
    #[serde(default)]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7, migration 0008): ask before you touch
// ---------------------------------------------------------------------------

/// Binding verdicts the answerer can give. `deny` and both waits BLOCK the
/// asker's claim until they lapse (time, fulfill) or the request is reopened.
pub const REQUEST_VERDICTS: [&str; 5] =
    ["allow", "deny", "allow_with_limits", "wait_until", "wait_until_done"];

/// A negotiation request: "may I work on <path>/<task>?" answered by the
/// owner (or any agent/human when `to_agent` is None).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRequest {
    pub id: String,
    pub from_agent: String,
    pub to_agent: Option<String>,
    pub subject: String,
    /// Normalized workspace-relative path, when the request targets a file.
    pub path: Option<String>,
    /// `pending` | `answered` | `fulfilled` | `withdrawn`.
    pub state: String,
    /// One of REQUEST_VERDICTS while answered; None while pending.
    pub verdict: Option<String>,
    /// Restrictions for `allow_with_limits` (binding text).
    pub limits: Option<String>,
    /// Gate time for `wait_until` (UTC, SQLite datetime format).
    pub wait_until: Option<String>,
    /// Task description for `wait_until_done`.
    pub wait_task: Option<String>,
    pub answered_by: Option<String>,
    pub answered_at: Option<String>,
    /// Agent Talk thread mirroring the negotiation for the human.
    pub thread_id: Option<String>,
    pub created_at: String,
}

impl AgentRequest {
    /// True while the verdict forbids the asker from claiming the path.
    /// `allow`/`allow_with_limits` never block; `deny` blocks forever;
    /// `wait_until` blocks until the gate passes; `wait_until_done` blocks
    /// until the answerer fulfills. A pending request blocks too (the owner
    /// has not said yes yet).
    pub fn blocks(&self, now_sql: &str) -> bool {
        match self.state.as_str() {
            "pending" => true,
            "answered" => match self.verdict.as_deref() {
                Some("deny") => true,
                Some("wait_until") => {
                    self.wait_until.as_deref().map(|t| t > now_sql).unwrap_or(true)
                }
                Some("wait_until_done") => true,
                _ => false,
            },
            _ => false,
        }
    }
}

/// List snapshot of requests for the UI / agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestList {
    pub contract_version: u32,
    pub workspace_id: String,
    pub requests: Vec<AgentRequest>,
}

impl Versioned for RequestList {
    fn version(&self) -> u32 {
        self.contract_version
    }
}

/// Snapshot of everyone online and what they are editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceSnapshot {
    pub contract_version: u32,
    pub workspace_id: String,
    pub agents: Vec<AgentPresence>,
}

impl Versioned for PresenceSnapshot {
    fn version(&self) -> u32 {
        self.contract_version
    }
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
        assert!(json.contains(&format!("\"contract_version\":{}", CONTRACT_VERSION)));
        let back: OpenWorkspace = serde_json::from_str(&json).unwrap();
        assert_eq!(q, back);
    }

    #[test]
    fn phase3_dtos_roundtrip_snake_case() {
        let detail = NodeDetail {
            node: NodeDto {
                id: "n1".into(),
                kind: NodeKind::Function,
                canonical_key: "function:src/lib.rs:run".into(),
                name: "run".into(),
                qualified_name: "run".into(),
                workspace_id: "w1".into(),
                file_id: Some("f1".into()),
                parent_id: None,
                language: Some("rust".into()),
                source_range: None,
                signature: None,
                content_hash: None,
                extractor_version: None,
                lifecycle_state: FactState::Current,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
            file: None,
            note: None,
            incoming: Vec::new(),
            outgoing: Vec::new(),
            truncated: false,
            location: Some(EditorTarget { path: "C:/game/src/lib.rs".into(), line: 10 }),
        };
        let json = serde_json::to_string(&detail).unwrap();
        assert!(json.contains("\"qualified_name\""));
        assert!(json.contains("\"lifecycle_state\":\"current\""));
        let back: NodeDetail = serde_json::from_str(&json).unwrap();
        assert_eq!(detail, back);

        let q: ListFilesQuery =
            serde_json::from_str("{\"contract_version\":4,\"workspace_id\":\"w1\"}").unwrap();
        assert_eq!(q.version(), 4);
    }

    #[test]
    fn app_settings_defaults_and_wire_shape() {
        let s = AppSettings::default();
        assert!(!s.ast_index, "AST indexing is opt-in");
        assert!(s.auto_refresh, "auto-refresh is on by default");
        assert_eq!(s.version(), CONTRACT_VERSION);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(&format!("\"contract_version\":{}", CONTRACT_VERSION)));
        assert!(json.contains("\"ast_index\":false"));
        assert!(json.contains("\"auto_refresh\":true"));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn file_graph_dtos_roundtrip_snake_case() {
        let q: FileGraphQuery = serde_json::from_str(
            "{\"contract_version\":4,\"file_id\":\"f1\",\"limit\":50}",
        )
        .unwrap();
        assert_eq!(q.version(), 4);
        assert_eq!(q.file_id, "f1");
        assert_eq!(q.limit, 50);
        let json = serde_json::to_string(&FileGraphQuery::new("f1")).unwrap();
        assert!(json.contains(&format!("\"contract_version\":{}", CONTRACT_VERSION)));
        assert!(json.contains("\"file_id\":\"f1\""));

        let r = FileGraphResult { nodes: Vec::new(), edges: Vec::new(), truncated: true };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"truncated\":true"));
        let back: FileGraphResult = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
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
