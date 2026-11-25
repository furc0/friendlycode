# ADR-001: Desktop platform, core language, and initial storage

- Status: Accepted for initial implementation
- Date: 2026-11-25

## Context

FriendlyCode needs a responsive desktop UI, a reliable local code indexer, a graph query engine, and later a collaborative online service. The tool should remain lightweight and must not require an LLM to discover technical relationships.

## Decision

Use a modular desktop architecture:
- Tauri 2 for the desktop shell.
- React + TypeScript for the UI.
- Rust for the local core, indexing pipeline, graph queries, and collaboration client.
- Tree-sitter for syntax parsing, with language-specific semantic adapters.
- SQLite for the local derived index and sync outbox.
- Rust + Axum + PostgreSQL for the future collaboration service.
- React Flow for graph visualization.

The initial application is a modular monolith, not a microservice system. Core modules communicate through typed internal interfaces. The collaboration server is separately deployable when remote collaboration is implemented.

## Rationale

Rust offers control over resource usage, safe concurrency, and a strong foundation for filesystem indexing and graph processing. Tauri avoids shipping a full Chromium runtime with the desktop app. React/TypeScript supports a rich graph UI. SQLite is sufficient for a local derived index. PostgreSQL is appropriate for shared multi-user state and transactional revision handling.

Tree-sitter is selected for syntax extraction, not as a claim of complete semantic resolution. Accurate cross-file references require language-specific tooling.

## Alternatives considered

### Electron + TypeScript/Node
Viable and simpler for a team already deeply invested in Node, but typically has a larger desktop runtime footprint. Reconsider if Tauri integration materially slows development.

### Rust-only native UI
Rejected initially because a custom graph-heavy UI would require more UI work and reduce reuse of the React ecosystem.

### SQLite as collaboration database
Rejected for shared multi-user writes and server-side authorization. SQLite remains local; PostgreSQL is the shared service database.

### Neo4j or another graph database
Not selected initially. First graph operations can be represented with indexed relational tables and recursive queries. Introduce a dedicated graph database only if measured query patterns or scale justify its operational cost.

### AI-generated graph as primary source
Rejected. It is expensive, non-deterministic, hard to audit, and can invent technical dependencies. AI proposes semantic knowledge; it does not replace code analysis.

## Consequences

- Rust/TypeScript contracts must be explicit and versioned.
- Parser adapters and test fixtures are required.
- Tauri permissions and filesystem access follow least privilege.
- Local SQLite is derived and rebuildable.
- Server synchronization requires schema versioning, authorization, and conflict handling.
- Initial language support must be explicitly scoped; universal language coverage is not promised.
