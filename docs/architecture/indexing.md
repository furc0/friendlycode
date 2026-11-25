# Indexing and Change Detection

Status: proposed baseline  
Version: 0.1

## 1. Responsibilities

The indexer discovers source-derived facts deterministically and updates the local graph without calling an LLM. It must never modify source files.

## 2. Pipeline

1. Workspace discovery and canonical path normalization.
2. Ignore filtering (.git, build outputs, dependencies, generated files, and user-configured paths).
3. File fingerprinting.
4. Parser selection by language and file type.
5. Syntax extraction (declarations, scopes, imports, call expressions, type uses, events, reads/writes where supported).
6. Language-specific semantic resolution (compiler/language-server/build metadata when available).
7. Graph normalization and symbol identity reconciliation.
8. Edge/evidence construction.
9. Atomic persistence of the file's new facts.
10. Marking removed declarations and obsolete evidence.
11. Updating affected reverse-dependency and summary freshness state.

## 3. Parsing versus semantic resolution

Tree-sitter is the baseline syntax parser. It identifies syntax nodes and source ranges, but cannot reliably resolve every identifier to its declaration across all languages and build configurations.

Each language adapter declares capabilities: declarations/scopes, imports, direct call expressions, resolved call targets, type references, reads/writes, event registration/emission, macro/generated code handling, and build configuration awareness.

A relationship that cannot be resolved remains unresolved or is represented as a syntactic reference. Do not invent a resolved CALLS edge.

For Rust, evaluate Cargo metadata and rust-analyzer/compiler-assisted resolution for semantic facts. Other languages use their own language services or compiler APIs.

## 4. Incremental indexing

Track per file:
- content hash;
- parser/grammar version;
- extractor version;
- semantic resolver version;
- last successful index revision;
- status and last error.

On change:
1. Debounce filesystem notifications.
2. Re-read and fingerprint the file.
3. Skip only if all relevant fingerprints and versions match.
4. Parse and extract into a staging result.
5. Reconcile symbols and evidence.
6. Commit replacement facts for that file atomically.
7. Recompute affected resolution regions when imports, exports, public signatures, or module structure change.

A file watcher is an optimization, not the sole correctness mechanism. Watcher overflow, missed events, branch switch, merge, parser upgrade, or manual request triggers reconciliation/full scan.

## 5. Deletion and rename

Do not physically erase graph identity immediately when a source declaration disappears. Mark it removed/tombstoned, close current locations/evidence, and preserve history. Reconciliation may link it to a renamed/moved symbol if evidence is strong. Ambiguous matches require review.

## 6. Failure isolation

A parser error in one file must not stop indexing other files. Keep last known-good facts for a file, mark its index state failed/stale, and expose the error. Do not replace valid facts with an empty graph on parse failure.

## 7. Full consistency audit

A full scan:
- enumerates the current workspace;
- checks file fingerprints and adapter versions;
- validates references and edge endpoints;
- identifies orphaned/stale facts;
- compares expected and persisted file sets;
- repairs the derived index in a controlled transaction or staged rebuild.

A full rebuild must be possible from source plus project metadata.

## 8. Performance and safety

- Stream files rather than loading the whole repository into memory.
- Bound parallelism and expose cancellation/progress.
- Respect ignore files and symlink policy; prevent traversal outside the selected workspace unless explicitly allowed.
- Avoid indexing secrets, binaries, generated output, and vendor directories by default.
- Never upload source content without explicit project-level permission.
- Record parser/extractor versions to make index results reproducible.
