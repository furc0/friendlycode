# Implementation Roadmap

Status: proposed  
Guideline: build and verify a thin vertical slice before expanding scope.

## Phase 0 — Architecture and contracts
- [x] Choose initial platform direction (ADR-001).
- [x] Define graph concepts and provenance requirements.
- [x] Define local-first and collaboration boundaries.
- [ ] Review specification and resolve open questions.
- [x] Define versioned Rust/TypeScript DTO contracts.
- [x] Write SQL migrations and migration tests.

Exit criteria: data contracts and repository boundaries are reviewed and internally consistent.

## Phase 1 — Desktop shell and local workspace
- [x] Tauri 2 + React/TypeScript shell. (UI scaffold with mock IPC; Tauri crate at shell-build stage.)
- [x] Rust core command boundary. (`commands.rs`: open_workspace/scan_workspace/search/neighborhood.)
- [x] Workspace selection and safe path handling.
- [x] Ignore configuration and progress/cancellation events.
- [x] Empty graph UI with search/navigation shell.

Exit criteria: app opens a workspace safely and reports scan status without modifying source files.

## Phase 2 — First language adapter and local index
- [x] Select the first target language (Rust first; multi-language adapter registry with generic fallback).
- [x] Tree-sitter parser integration (tree-sitter 0.25 + tree-sitter-rust 0.24).
- [x] Extract files, modules, declarations, scopes, and direct call expressions.
- [ ] Add language-specific semantic resolution where practical (partial: unique-name + self/Self resolution; ambiguity => diagnostics).
- [x] SQLite migrations, repository layer, and deterministic fixtures.
- [x] Full scan and incremental update.

Exit criteria: fixtures produce stable nodes/edges; repeated indexing is idempotent; edits/deletes are reflected; parser errors do not erase last-known-good data.

## Phase 3 — Graph browsing and inspection
- [x] Search by symbol/path/kind. (`search_nodes` with parameterized kind filter; UI search box + kind dropdown.)
- [x] Project and file hierarchy. (`list_files` with symbol counts + tombstone display; `list_children` drill-down.)
- [x] Caller/callee neighborhood. (bounded BFS up to `depth` hops with per-edge evidence and size limit.)
- [x] Node detail panel with summary, location, evidence, and freshness. (`get_node_detail`: incoming/outgoing edges with evidence rows, editor location, lifecycle badge.)
- [x] Progressive expansion, filters, graph size limits. (limits + `truncated` flags end-to-end; graph accumulates per selection with reset.)
- [x] Open source location in configured editor. (`EditorTarget` with canonical path validated inside workspace root; on-demand `get_source_snippet` reads disk, never stores raw code; "Open in editor" in UI.)

Exit criteria: developer navigates from a feature/file to a symbol and inspects why a relationship exists.

## Phase 4 — Semantic metadata
- Versioned workflow and constraint format.
- Human-created semantic records.
- AI proposal API with validation and review states.
- Summary freshness tied to source hashes.
- Metadata validation and merge-friendly format.

Exit criteria: semantic knowledge survives rebuilds and Git collaboration; unreviewed proposals are visually distinct.

## Phase 5 — Impact and AI context
- Bounded dependency traversal.
- Impact analysis with edge-path explanations.
- Context builder with byte/token budget and relevance rules.
- Provider-neutral read API.
- Relevant tests and constraints included.
- AI change proposal validation.

Exit criteria: task-specific context is reproducible, bounded, explainable, and excludes unrelated graph regions.

## Phase 6 — Online collaboration
- Axum service and PostgreSQL schema.
- Authentication and project-role authorization tests.
- Project registration and explicit publish policy.
- Revisioned push/pull API and durable client outbox.
- Conflict resolution for semantic records.
- Audit log, backup, and deletion/export procedures.

Exit criteria: two clients share a reviewed graph revision, work offline, reconnect, and resolve concurrent edits without silent data loss.

## Phase 7 — Quality and language expansion
- Full consistency audit and recovery tools.
- More language adapters based on actual usage.
- Runtime trace ingestion where useful.
- Performance benchmarks on representative large repositories.
- Security review and release packaging.

## Release gates

Do not advance a phase merely because the UI looks complete. Each phase requires automated tests, documented limitations, and acceptance evidence. Keep unsupported language features explicit rather than implying complete analysis.
