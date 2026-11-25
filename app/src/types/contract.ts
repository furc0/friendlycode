// Hand-maintained mirror of crates/fc-core/src/contract.rs — keep in sync. CONTRACT_VERSION = 1
//
// Rules (docs/architecture/data-model.md):
// - Every DTO is `snake_case` on the wire and carries `contract_version`.
// - Identity is a UUID string derived from a canonical key, never a path+line.
// - Facts (source-derived) and assertions (semantic) keep separate status enums.

export const CONTRACT_VERSION = 1;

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
// Responses & events (core -> UI)
// ---------------------------------------------------------------------------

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
