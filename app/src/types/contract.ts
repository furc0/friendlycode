// Hand-maintained mirror of crates/fc-core/src/contract.rs — keep in sync. CONTRACT_VERSION = 7
//
// Rules (docs/architecture/data-model.md):
// - Every DTO is `snake_case` on the wire and carries `contract_version`.
// - Identity is a UUID string derived from a canonical key, never a path+line.
// - Facts (source-derived) and assertions (semantic) keep separate status enums.

export const CONTRACT_VERSION = 7;

/** Marker for DTOs that must embed the contract version. */
export interface Versioned {
  contract_version: number;
}

export type NodeKind =
  | "workspace"
  | "directory"
  | "file"
  | "module"
  | "function"
  | "method"
  | "class"
  | "interface"
  | "trait"
  | "enum"
  | "type_alias"
  | "constant"
  | "variable"
  | "field"
  | "parameter"
  | "macro"
  | "ui_component"
  | "event"
  | "state"
  | "api_endpoint"
  | "asset"
  | "configuration"
  | "test"
  | "feature"
  | "workflow"
  | "workflow_step"
  | "constraint"
  | "external_dependency";

/** Lifecycle of a source-derived fact. */
export type FactState = "current" | "stale" | "unresolved" | "removed";

/** Verification state of a semantic assertion (never mixed with FactState). */
export type VerificationState =
  | "proposed"
  | "confirmed"
  | "rejected"
  | "superseded";

/** Where a fact came from. Never collapse these in UI or API. */
export type Origin =
  | "parser"
  | "compiler"
  | "language_server"
  | "runtime_trace"
  | "metadata"
  | "human"
  | "ai_proposal";

/** Typed edge categories (data-model.md §5). Serialized SCREAMING_SNAKE_CASE. */
export type EdgeType =
  // Structural
  | "CONTAINS"
  | "DEFINES"
  | "MEMBER_OF"
  | "IMPORTS"
  | "EXTENDS"
  | "IMPLEMENTS"
  | "DEPENDS_ON_PACKAGE"
  // Technical
  | "CALLS"
  | "REFERENCES"
  | "READS"
  | "WRITES"
  | "USES_TYPE"
  | "EMITS"
  | "SUBSCRIBES_TO"
  | "RENDERS"
  | "TESTS"
  | "OVERRIDES"
  | "PASSES_AS_CALLBACK"
  | "REGISTERS"
  | "CONFIGURES"
  // Semantic
  | "PART_OF"
  | "REQUIRES"
  | "MUST_BE_COMPATIBLE_WITH"
  | "PROTECTS"
  | "ALTERNATIVE_TO"
  | "IMPLEMENTS_FEATURE"
  | "CONSTRAINED_BY"
  // Workflow
  | "HAS_STEP"
  | "NEXT_STEP"
  | "TRIGGERS"
  | "BRANCHES_TO"
  | "STARTS"
  | "FINISHES";

/** Byte/line range evidence in a source file. */
export interface SourceRange {
  start_byte: number;
  end_byte: number;
  start_line: number;
  start_col: number;
  end_line: number;
  end_col: number;
}

export interface EvidenceDto {
  id: string;
  edge_id: string;
  origin: Origin;
  file_id: string | null;
  range: SourceRange | null;
  detail: string | null;
  source_hash: string | null;
  observed_at: string;
}

export interface NodeDto {
  id: string;
  kind: NodeKind;
  canonical_key: string;
  name: string;
  qualified_name: string;
  workspace_id: string;
  file_id: string | null;
  parent_id: string | null;
  language: string | null;
  source_range: SourceRange | null;
  signature: string | null;
  content_hash: string | null;
  extractor_version: string | null;
  lifecycle_state: FactState;
  created_at: string;
  updated_at: string;
}

export interface EdgeDto {
  id: string;
  source_id: string;
  target_id: string;
  edge_type: EdgeType;
  origin: Origin;
  fact_state: FactState;
  verification: VerificationState | null;
  extractor_version: string | null;
  evidence: EvidenceDto[];
  created_at: string;
  updated_at: string;
}

// ---------------------------------------------------------------------------
// Commands (UI -> core)
// ---------------------------------------------------------------------------

export interface OpenWorkspace extends Versioned {
  path: string;
}

export interface SearchQuery extends Versioned {
  text: string;
  kinds: NodeKind[];
  limit: number;
}

export interface NeighborhoodQuery extends Versioned {
  node_id: string;
  depth: number;
  edge_types: EdgeType[];
  limit: number;
}

// ---------------------------------------------------------------------------
// Phase 3 navigation queries
// ---------------------------------------------------------------------------

export interface ListFilesQuery extends Versioned {
  workspace_id: string;
}

export interface ChildrenQuery extends Versioned {
  parent_id: string;
  limit: number;
}

export interface NodeDetailQuery extends Versioned {
  node_id: string;
  /** Max incoming/outgoing edges per direction (graph size limit). */
  limit: number;
}

export interface SourceSnippetQuery extends Versioned {
  node_id: string;
}

/** File-centered graph request: symbols of one file and all their edges. */
export interface FileGraphQuery extends Versioned {
  file_id: string;
  /** Max edges returned (graph size limit; 0 -> core default). */
  limit: number;
}

// ---------------------------------------------------------------------------
// App settings (contract v3)
// ---------------------------------------------------------------------------

/**
 * App-level settings persisted in the `app_settings` KV table.
 * Defaults: ast_index=false (file-only index), auto_refresh=true (watcher).
 */
export interface AppSettings extends Versioned {
  /** When false, indexing stores only file nodes (no symbols/edges). */
  ast_index: boolean;
  /** When true, a file-watcher triggers incremental rescans on disk edits. */
  auto_refresh: boolean;
}

// ---------------------------------------------------------------------------
// Staleness probe (contract v4 addition, migration 0005)
// ---------------------------------------------------------------------------

/**
 * How out-of-date the index is compared with the files on disk. Cheap
 * probe: mtime+size first, content hash only for files whose mtime moved.
 * `changed + removed + new_files > 0` means the graph is stale and a
 * re-index is recommended.
 */
export interface StalenessReport extends Versioned {
  /** Indexed files whose on-disk mtime/size moved since the last scan. */
  changed: number;
  /** Indexed files that no longer exist on disk. */
  removed: number;
  /** Files on disk that the index does not know yet. */
  new_files: number;
  /** mtime moved but content hash matches (touch/checkout). */
  touched: number;
  /** Total files currently in the index (non-removed). */
  indexed_total: number;
  /** Milliseconds the probe took. */
  duration_ms: number;
}

// ---------------------------------------------------------------------------
// Responses & events (core -> UI)
// ---------------------------------------------------------------------------

/** A file row for the project/file hierarchy panel. */
export interface FileEntry {
  id: string;
  workspace_id: string;
  /** Repo-relative normalized path (forward slashes). */
  rel_path: string;
  name: string;
  language: string | null;
  content_hash: string;
  lifecycle_state: FactState;
  /** Number of current symbol nodes declared in this file. */
  symbol_count: number;
  updated_at: string;
}

/** Full inspection payload for the node detail panel (Phase 3). */
export interface NodeDetail {
  node: NodeDto;
  /** File the node is located in (None for workspace/module nodes). */
  file: FileEntry | null;
  /** User note attached to the node (null when no note exists). */
  note: NodeNote | null;
  /** Edges pointing at the node (callers, tests, …) with evidence. */
  incoming: EdgeDto[];
  /** Edges leaving the node (callees, contains, …) with evidence. */
  outgoing: EdgeDto[];
  /** True when either direction hit the limit. */
  truncated: boolean;
  /** Best-known source location for "open in editor". */
  location: EditorTarget | null;
}

/** Where to open in an external editor. */
export interface EditorTarget {
  /** Absolute path validated to stay inside the workspace root. */
  path: string;
  line: number;
}

/** User note attached to a graph node (contract v4, migration 0004).
 *  One note per node; the body is plain text (Obsidian-style). */
export interface NodeNote {
  node_id: string;
  body: string;
  created_at: string;
  updated_at: string;
}

/** Read the note of one node. */
export interface NodeNoteQuery extends Versioned {
  node_id: string;
}

/** Create/update the note of one node. Blank body deletes the note. */
export interface SetNodeNote extends Versioned {
  node_id: string;
  body: string;
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5, migration 0006)
// ---------------------------------------------------------------------------

/**
 * A conversation thread where project agents (and the human) ask each other
 * questions about the codebase. Optionally anchored to the code node the
 * question is about; the anchor is cleared when the node leaves the index —
 * the conversation itself is user data and survives re-indexing.
 */
export interface AgentThread {
  id: string;
  workspace_id: string;
  title: string;
  /** Display name of the creator (agent or human). */
  author: string;
  /** Optional code node the thread is about. */
  node_id: string | null;
  /** "open" | "resolved". */
  state: string;
  /** Messages newer than the reader's last_seen_at. */
  unread: number;
  last_seen_at: string | null;
  created_at: string;
  updated_at: string;
}

/** One message inside an agent thread (append-only). */
export interface AgentMessage {
  id: string;
  thread_id: string;
  author: string;
  /** "agent" | "human" — lets the UI style the human apart. */
  author_kind: string;
  body: string;
  created_at: string;
}

/** A thread with its full transcript, oldest message first. */
export interface AgentThreadDetail extends Versioned {
  thread: AgentThread;
  messages: AgentMessage[];
}

/** List threads of a workspace (most recently active first). */
export interface ListAgentThreads extends Versioned {
  workspace_id: string;
}

/** Open one thread (transcript + mark it seen). */
export interface AgentThreadQuery extends Versioned {
  thread_id: string;
}

/** Create a thread with its first message. */
export interface CreateAgentThread extends Versioned {
  workspace_id: string;
  title: string;
  author: string;
  author_kind?: string | null;
  node_id?: string | null;
  /** Body of the opening message. */
  body: string;
}

/** Append a reply to a thread. */
export interface PostAgentMessage extends Versioned {
  thread_id: string;
  author: string;
  author_kind?: string | null;
  body: string;
}

/** Change a thread's state ("open" | "resolved"). */
export interface SetAgentThreadState extends Versioned {
  thread_id: string;
  state: string;
}

/** Transient source view — raw code is NEVER stored in the database. */
export interface SourceSnippet {
  node_id: string;
  rel_path: string;
  start_line: number;
  end_line: number;
  text: string;
  /** True when the on-disk hash differs from the indexed hash (stale view). */
  modified_since_index: boolean;
}

/**
 * Agent presence (contract v6, migration 0007) — mirrors the Rust DTOs in
 * crates/fc-core/src/contract.rs. Presence lives independently of the map
 * view: an agent that only opened a file is still visible via heartbeat.
 */

/** A claim on one workspace-relative file path. */
export interface AgentClaim {
  /** Normalized workspace-relative path (forward slashes, lowercase). */
  path: string;
  agent: string;
  note: string | null;
  claimed_at: string;
  expires_at: string;
  /** Claim not yet expired. */
  active: boolean;
}

/** One online agent: heartbeat + the files it currently claims. */
export interface AgentPresence {
  agent: string;
  /** Free-form role shown in the UI ("indexer", "tester", ...). */
  role: string | null;
  /** "idle" | "editing" | "asking". */
  status: string;
  last_seen_at: string;
  /** Heartbeat fresher than PRESENCE_TTL_SECS (120 s). */
  online: boolean;
  /** Non-expired claims held by this agent. */
  claims: AgentClaim[];
  /** Where the agent works right now: workspace-relative file (migration 0009). */
  file?: string | null;
  /** Line inside `file` (optional). */
  line?: number | null;
  /** Symbol inside `file` (optional). */
  symbol?: string | null;
}

/** One entry of an agent's activity journal (migration 0009). */
export interface AgentActivity {
  id: number;
  agent: string;
  /** Short action label: claim | release | edit | read | note | ask | ... */
  action: string;
  path: string | null;
  line: number | null;
  note: string | null;
  at: string;
}

/** Result of a claim: granted, or a conflict naming the current holder. */
export interface ClaimOutcome {
  granted: boolean;
  claim: AgentClaim;
  conflict: AgentClaim | null;
  /** When not granted because of a verdict: the binding request. */
  blocked_by?: AgentRequest | null;
  /** Human/agent-readable explanation (conflict holder, verdict, limits). */
  reason?: string | null;
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7, migration 0008): ask before you touch
// ---------------------------------------------------------------------------

/** Lifecycle of a negotiation request. */
export type RequestState = "pending" | "answered" | "fulfilled" | "withdrawn";

/** Binding verdicts the answerer can give. `deny` and both waits BLOCK the
 *  asker's claim until they lapse (time, fulfill) or the request reopens. */
export type RequestVerdict =
  | "allow"
  | "deny"
  | "allow_with_limits"
  | "wait_until"
  | "wait_until_done";

/**
 * A negotiation request: "may I work on <path>/<task>?" answered by the
 * owner (or any agent/human when `to_agent` is null).
 */
export interface AgentRequest {
  id: string;
  from_agent: string;
  to_agent: string | null;
  subject: string;
  /** Normalized workspace-relative path, when the request targets a file. */
  path: string | null;
  /** "pending" | "answered" | "fulfilled" | "withdrawn". */
  state: string;
  /** One of RequestVerdicts once answered; null while pending. */
  verdict: string | null;
  /** Restrictions for `allow_with_limits` (binding text). */
  limits: string | null;
  /** Gate time for `wait_until` (UTC, SQLite datetime format). */
  wait_until: string | null;
  /** Task description for `wait_until_done`. */
  wait_task: string | null;
  answered_by: string | null;
  answered_at: string | null;
  /** Agent Talk thread mirroring the negotiation for the human. */
  thread_id: string | null;
  created_at: string;
}

/** Ask permission to work on a file/task (agent_ask). */
export interface AgentAsk extends Versioned {
  workspace_id: string;
  from_agent: string;
  to_agent?: string | null;
  subject: string;
  path?: string | null;
  note?: string | null;
}

/** Answer a pending request with a binding verdict (agent_answer). */
export interface AgentAnswer extends Versioned {
  request_id: string;
  by_agent: string;
  verdict: string;
  limits?: string | null;
  wait_until?: string | null;
  wait_task?: string | null;
}

/** Fulfill a wait_until_done request (request_fulfill). */
export interface RequestFulfill extends Versioned {
  request_id: string;
  by_agent: string;
}

/** Withdraw one's own request (request_withdraw). */
export interface RequestWithdraw extends Versioned {
  request_id: string;
  by_agent: string;
}

/** Live requests (pending/answered), optionally filtered by agent. */
export interface RequestListQuery extends Versioned {
  workspace_id: string;
  agent?: string | null;
  include_closed?: boolean;
}

/** Snapshot of everyone online and what they are editing. */
export interface PresenceSnapshot extends Versioned {
  workspace_id: string;
  agents: AgentPresence[];
}

export interface WorkspaceInfo {
  workspace_id: string;
  root: string;
  name: string;
  indexed_commit: string | null;
  schema_version: number;
}

export interface SearchHit {
  node: NodeDto;
  score: number;
}

export interface Neighborhood {
  root_id: string;
  nodes: NodeDto[];
  edges: EdgeDto[];
  truncated: boolean;
}

/**
 * File-centered subgraph: the file node, its symbols, every edge touching
 * those symbols (incoming and outgoing), and the external endpoints of
 * those edges. `truncated` = more edges existed beyond the limit.
 */
export interface FileGraphResult {
  nodes: NodeDto[];
  edges: EdgeDto[];
  truncated: boolean;
}

/** Progress/cancellation events emitted by long-running operations. */
export type IndexEvent =
  | { type: "scan_started"; workspace_id: string; total_files: number }
  | {
      type: "file_indexed";
      workspace_id: string;
      path: string;
      done: number;
      total: number;
    }
  | { type: "file_failed"; workspace_id: string; path: string; error: string }
  | {
      type: "index_finished";
      workspace_id: string;
      run_id: string;
      indexed: number;
      failed: number;
      duration_ms: number;
    }
  | { type: "index_cancelled"; workspace_id: string; run_id: string };
