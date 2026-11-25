# Graph Data Model

Status: proposed baseline  
Version: 0.1

## 1. Model overview

FriendlyCode uses one typed, directed property graph. Nodes represent project entities; edges represent typed relationships. The graph is a projection over source-derived facts, project-authored semantic records, and accepted annotations.

Do not model every visual grouping as a parent-child tree. A symbol can participate in multiple workflows and be depended on by many callers. Structural containment and semantic membership are separate edge types.

## 2. Node categories

The extensible registry should include:
- Workspace/project
- Directory
- File
- Module/package
- Symbol: function, method, class, interface, trait, enum, type alias, constant, variable, field, parameter, macro
- UI component
- Event/topic
- State/store
- API/endpoint
- Asset/resource
- Configuration
- Test/test suite
- Feature/system
- Workflow/process/step
- Constraint/invariant
- External dependency/service

Not every node type is rendered by default. Local variables and parameters may be indexed as scoped symbols or compact facts; the UI hides them unless the user drills into implementation details. This prevents graph clutter while retaining detail.

## 3. Stable identity

Never use line numbers as identity.

Each node has an immutable internal ID, node type, canonical identity key, repository/workspace identity, qualified name where applicable, current source locations, language, owning file/module, content/signature hashes, and lifecycle state.

For source symbols, the canonical key combines language, symbol kind, qualified name, signature, and enclosing scope. Derive a deterministic ID (for example UUIDv5) from the canonical key within a repository namespace. When a rename or move changes the key, reconcile using syntax kind, signature, enclosing scope, Git diff, and content similarity. Rename matching is heuristic: ambiguous matches must be surfaced, not silently merged.

For files, use repository-relative normalized paths as the canonical key while preserving rename history. Semantic records use explicit UUIDs stored in project metadata.

## 4. Node record

Common fields:
- id, kind, canonical_key
- name, qualified_name
- summary (optional, versioned separately from source facts)
- workspace_id, file_id, parent_id where applicable
- language, source_range (byte offsets and line/column)
- signature, content_hash, extractor_version
- lifecycle_state (active, stale, deleted/tombstoned, unresolved)
- created_at, updated_at

Descriptions include provenance and freshness metadata. A summary generated from an earlier source hash becomes stale when its underlying symbol changes.

## 5. Edge categories

### Structural
CONTAINS, DEFINES, MEMBER_OF, IMPORTS, EXTENDS, IMPLEMENTS, DEPENDS_ON_PACKAGE.

### Technical
CALLS, REFERENCES, READS, WRITES, USES_TYPE, EMITS, SUBSCRIBES_TO, RENDERS, TESTS, OVERRIDES, PASSES_AS_CALLBACK, REGISTERS, CONFIGURES.

### Semantic
PART_OF, REQUIRES, MUST_BE_COMPATIBLE_WITH, PROTECTS, ALTERNATIVE_TO, IMPLEMENTS_FEATURE, CONSTRAINED_BY.

### Workflow
HAS_STEP, NEXT_STEP, TRIGGERS, BRANCHES_TO, STARTS, FINISHES.

The registry is extensible. Edge semantics, direction, allowed source/target kinds, and whether the edge is derived or authored must be documented. Avoid ambiguous generic relationships when a precise type exists.

## 6. Edge evidence and provenance

An edge is never a bare source-to-target pair. Store:
- edge ID;
- source and target node IDs;
- relationship type;
- origin: parser, compiler, language server, runtime trace, metadata, human, AI proposal;
- verification state;
- one or more evidence records;
- extractor/schema version;
- observed source revision/content hashes;
- timestamps and actor where applicable.

Evidence may include source file/range, AST node kind, compiler symbol identity, runtime trace ID, or metadata record ID. Multiple call sites may support the same logical edge; preserve evidence per occurrence.

Do not assign arbitrary numeric confidence to facts. Prefer explicit evidence quality and state. If probabilistic ranking is later needed for UI ordering, keep it separate from truth status.

## 7. Verification states

For semantic assertions: proposed, confirmed, rejected, superseded.

For source-derived facts: current, stale, unresolved, removed.

Do not use one status enum for both dimensions. A syntactically observed call can be current while its target resolution is unresolved. A human-confirmed semantic relationship can be superseded after its source entities are removed.

## 8. Workflows and constraints

A workflow is a semantic node with ordered/conditional steps and membership edges. It may reference symbols, events, states, APIs, tests, and constraints. Workflow steps support branching and optional entry/exit points; do not assume every process is a simple linear chain.

A constraint is an explicit invariant or compatibility rule. It includes statement, scope, author/provenance, status, rationale, validation method (test, static rule, manual review, or none), and relevant tests.

A constraint is not automatically enforceable just because it is stored. The UI distinguishes documented rules from machine-checked rules.

## 9. Initial SQLite schema

Use normalized relational tables:
- workspaces
- files
- nodes
- node_locations
- edges
- edge_evidence
- semantic_records
- summaries
- index_runs
- file_index_state
- schema_migrations
- sync_outbox

Index node kind/name/qualified name, edge source/target/type, file path, and evidence source location. Use bounded recursive graph queries. Keep raw source code out of the index database.

Exact SQL DDL is a separate implementation artifact and must have migrations and fixture-based tests.
