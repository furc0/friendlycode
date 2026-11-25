# FriendlyCode

FriendlyCode is a local-first desktop application for understanding, navigating, and collaboratively maintaining a software project's architecture graph.

## Principles
- Source code and language tooling establish technical facts; indexing does not require an LLM.
- AI consumes bounded graph context and may propose semantic relationships, but proposals are never silently treated as verified facts.
- Local indexing and browsing work offline.
- Every relationship records provenance and supporting evidence.
- The graph can represent a large project without rendering every node at once.
- The local index is rebuildable; durable architectural knowledge is versioned with the project.

## Planned technology
- Desktop: Tauri 2
- UI: React + TypeScript
- Core/indexer: Rust
- Syntax parsing: Tree-sitter plus language-specific semantic adapters
- Local derived index: SQLite
- Collaboration service: Rust + Axum + PostgreSQL
- Graph UI: React Flow

These are initial architecture decisions, not a claim that all languages or integrations are already supported.

## Documentation
- [Architecture overview](docs/architecture/overview.md)
- [Architecture decisions](docs/architecture/decisions/ADR-001-platform-and-core.md)
- [Graph data model](docs/architecture/data-model.md)
- [Indexing](docs/architecture/indexing.md)
- [Collaboration](docs/architecture/collaboration.md)
- [Roadmap](docs/roadmap.md)

## Status
Architecture and specification stage. Implementation begins after the core contracts and acceptance criteria are reviewed.
