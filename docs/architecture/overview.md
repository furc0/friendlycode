# Architecture Overview

Status: proposed baseline  
Version: 0.1

## 1. Product goal

FriendlyCode maintains an evidence-backed graph of a software project. Developers explore it visually; AI coding agents query a bounded, task-specific view before planning or changing code.

The graph represents:
1. Code structure and technical dependencies discovered from source files and language tooling.
2. Semantic architecture such as features, workflows, invariants, and domain relationships, authored by people or proposed by AI and explicitly reviewed.

FriendlyCode must not require an LLM call to discover ordinary code relationships or refresh the technical index.

## 2. Non-goals for the first release

- Replacing Git or an IDE.
- Rewriting or formatting source code.
- Claiming complete runtime knowledge from static analysis.
- Automatically accepting AI-generated architectural assertions.
- Uploading source code to a collaboration server by default.
- Supporting every programming language on day one.
- Introducing microservices or a distributed graph database without demonstrated need.

## 3. Core principles

### Evidence before inference
Every graph fact has provenance. A direct call extracted from syntax or semantic tooling differs from an AI suggestion that two systems are conceptually related. UI and API must never silently collapse these categories.

### Separate facts, assertions, and presentation
Source files and language tooling provide technical evidence. Project metadata stores human-confirmed architecture and constraints. AI may submit proposals. The graph projection combines these records. Layout, filters, and visual state are not authoritative architecture data.

### Local-first, collaborative by design
The application indexes the developer's local checkout. Local browsing and indexing work offline. Collaboration synchronizes explicitly selected graph records and architecture metadata, not source code by default.

### Incremental, but auditable
A file change should normally re-index only that file and dependency-resolution regions affected by it. A full scan and consistency audit must remain available.

### Progressive disclosure
The underlying model can be detailed, but the default view should be useful: project → subsystem/feature → file/type → symbol → local details. Users expand only the relevant neighborhood.

## 4. System components

### Desktop application
Tauri 2 hosts the React/TypeScript UI and Rust core. The UI communicates with the core through a typed command/event boundary. The UI must not access SQLite directly.

### Rust core
Keep a modular core with explicit boundaries:
- workspace discovery and filesystem safety;
- parser/language registry;
- syntax extraction;
- semantic resolution adapters;
- graph normalization and identity;
- local SQLite repository;
- incremental index coordinator;
- impact/context query engine;
- provider-neutral AI context API;
- collaboration client and sync queue.

Do not split these modules into separate processes unless profiling or isolation requirements justify it.

### Language analysis
Tree-sitter provides syntax trees and source ranges. It is not, by itself, a complete semantic resolver. Language adapters may enrich syntax facts with compiler, language-server, build-system, or runtime evidence. Each adapter declares its capabilities and limitations.

### Local persistence
SQLite stores a rebuildable derived index, local cache, and sync outbox. Durable project-authored semantic records are stored in versioned project metadata files so they can be reviewed and versioned with Git. The database must be reconstructible from source plus metadata.

### Collaboration service
A Rust/Axum service and PostgreSQL store shared project membership, published graph revisions, reviewed semantic records, and revision history. HTTP synchronization is the first transport. Real-time presence/WebSocket updates are optional later work.

### AI integration
AI uses a provider-neutral, read-oriented query API for context retrieval. Proposals use a separate write path and require validation and an explicit acceptance policy. The indexer itself never calls an LLM.

## 5. Data flow

1. User selects a local workspace.
2. Workspace scanner applies ignore rules and identifies supported files.
3. Parser adapters extract declarations, scopes, references, imports, call expressions, events, and source evidence.
4. Semantic adapters resolve references where supported.
5. Graph normalizer assigns stable identities and creates typed, evidence-backed edges.
6. Index coordinator commits an atomic update to SQLite.
7. UI queries a bounded graph neighborhood and renders it progressively.
8. AI context builder selects relevant nodes, edges, summaries, constraints, and tests under a token/byte budget.
9. AI may propose semantic records; proposals are validated and remain unconfirmed until accepted.
10. Collaboration sync publishes permitted graph/metadata changes against a Git commit and server revision.

## 6. Truth and evidence model

Do not use a single numeric confidence score as a substitute for evidence.

Each fact/edge records origin (parser, compiler, language server, runtime trace, project metadata, human, or AI proposal), verification state, evidence locations or supporting record IDs, extractor version, source revision/content hash, and timestamps/actor where applicable.

Static analysis can establish that a call expression exists; it cannot always establish that a branch executes or that a gameplay rule is semantically correct. Runtime evidence and human/AI assertions remain distinguishable.

## 7. Initial implementation boundary

The first implementation proves one end-to-end vertical slice:
- open a local workspace;
- index a deliberately small supported language subset;
- persist files, symbols, and direct calls;
- browse a searchable graph;
- inspect a symbol and its callers/callees;
- update the index after a file edit;
- export a bounded context package.

Collaboration, multiple language adapters, advanced semantic workflows, and AI proposal tooling follow after the local graph is correct and testable.
