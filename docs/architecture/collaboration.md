# Collaboration and Synchronization

Status: proposed baseline  
Version: 0.1

## 1. Goals

Two or more developers inspect the same project architecture, share reviewed semantic knowledge, and see compatible graph state while retaining independent local workspaces. Local indexing and browsing continue offline.

## 2. Source ownership

- Git owns source code and its revision history.
- Versioned project metadata owns durable, reviewable semantic records (workflows, constraints, confirmed relationships).
- Each desktop installation owns its local SQLite derived index and cache.
- The collaboration service owns user/project membership, published graph revisions, synchronization state, and server-side audit history.

SQLite is not shared over the network and is never used as a multi-user database.

## 3. Default privacy boundary

Do not upload source code, full file contents, secrets, or arbitrary local paths by default.

A project owner explicitly chooses what graph data can be published. Graph metadata can reveal proprietary structure (names, paths, signatures, dependency relationships), so it is sensitive and protected by project membership and access controls.

Initial sync may include project-relative paths, symbol identifiers/kinds/names/signatures, typed edges/evidence ranges, accepted semantic records/constraints, source Git commit SHA, and schema/adapter versions. Source snippets and full contents require separate explicit opt-in and minimization.

## 4. Revisions and compatibility

Every published graph snapshot/delta is tied to project ID, Git commit SHA (and branch/ref where useful), graph schema version, parser/extractor versions, and monotonically increasing server revision.

Never merge facts from different Git commits as if they described one identical code state. The UI identifies the indexed commit and shows when the local checkout differs from the shared baseline.

## 5. Synchronization model

Start with HTTP pull/push and a durable outbox:
- accepted local metadata changes enter the sync outbox;
- client pushes against the last known server revision;
- server validates membership, schema version, and expected revision;
- server records an immutable change event and returns the new revision;
- clients pull changes after their last acknowledged revision;
- retries are idempotent using operation IDs.

Use optimistic concurrency. If two users edit the same semantic record, do not silently use last-write-wins. Return a conflict with both versions and require resolution. Independent records sync without conflict.

WebSockets/presence can be added later; correctness must not depend on a persistent socket.

## 6. Server architecture

Initial service: Rust + Axum, PostgreSQL, versioned HTTP API, authentication, project membership/role checks, append-only audit/change events, schema migrations, rate limits, and request-size limits.

Do not add Redis, Kafka, Kubernetes, or microservices in the first version without measured need.

## 7. Security requirements

- TLS for remote communication.
- Store tokens in the OS credential store, never in project files or plaintext config.
- Enforce authorization on every project-scoped read/write.
- Validate incoming graph records and allowed node/edge kinds.
- Treat AI proposals and imported metadata as untrusted input.
- Limit payload size and graph traversal depth.
- Provide project export and deletion flows.
- Log security-relevant actions without logging source contents or credentials.

## 8. Multi-user identity and authorship

Every accepted semantic record has an author, timestamps, and revision. AI proposals identify actor/provider/model when available, but are not attributed to a human reviewer. Initial roles: owner, editor, viewer.

## 9. Open decisions before implementation

- Identity provider and account lifecycle.
- Hosting/deployment target.
- Retention and backup policy.
- Whether source snippets may be shared for selected projects.
- Whether graph snapshots publish automatically or only on explicit user action.

Resolve these before enabling remote collaboration for real projects.
