// Thin invoke wrapper over Tauri IPC with a self-contained mock mode.
// When window.__TAURI__ is absent (plain `vite dev`/`vite build` without the
// Rust shell) every known command is answered from an in-memory sample graph
// so the UI builds and runs standalone.

import {
  CONTRACT_VERSION,
  type AgentClaim,
  type AgentMessage,
  type AgentPresence,
  type AgentActivity,
  type AgentRequest,
  type AgentThread,
  type AgentThreadDetail,
  type AgentThreadQuery,
  type AppSettings,
  type ChildrenQuery,
  type CreateAgentThread,
  type EdgeDto,
  type EdgeType,
  type EvidenceDto,
  type FileEntry,
  type FileGraphQuery,
  type FileGraphResult,
  type ListFilesQuery,
  type Neighborhood,
  type NeighborhoodQuery,
  type NodeDetail,
  type NodeDetailQuery,
  type NodeDto,
  type NodeKind,
  type NodeNote,
  type NodeNoteQuery,
  type PostAgentMessage,
  type SearchHit,
  type SearchQuery,
  type SetAgentThreadState,
  type SetNodeNote,
  type SourceSnippet,
  type SourceSnippetQuery,
  type WorkspaceInfo,
} from "../types/contract";

// ---------------------------------------------------------------------------
// Tauri bridge
// ---------------------------------------------------------------------------

interface TauriGlobal {
  core?: {
    invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
  event?: {
    listen?: (
      event: string,
      handler: (payload: { payload: unknown }) => void,
    ) => Promise<unknown>;
  };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
  }
}

export async function invoke<T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const tauri = typeof window !== "undefined" ? window.__TAURI__ : undefined;
  if (tauri?.core?.invoke) {
    return (await tauri.core.invoke(cmd, args)) as T;
  }
  return (await mockInvoke(cmd, args)) as T;
}

/** True when running inside the real Tauri shell (not the vite mock mode). */
export function isTauri(): boolean {
  return (
    typeof window !== "undefined" &&
    Boolean(window.__TAURI__?.core?.invoke)
  );
}

/** Subscribe to backend "index-event" stream (real shell only). */
export async function listenIndexEvent(
  cb: (event: unknown) => void,
): Promise<void> {
  const listen =
    typeof window !== "undefined" ? window.__TAURI__?.event?.listen : undefined;
  if (!listen) return;
  await listen("index-event", (payload) => cb(payload.payload));
}

// ---------------------------------------------------------------------------
// Mock graph (sample Rust game project)
// ---------------------------------------------------------------------------

const WORKSPACE_ID = "ws-mock-0001";
const NOW = "2025-01-01T00:00:00Z";

function range(startLine: number, endLine: number) {
  return {
    start_byte: startLine * 40,
    end_byte: endLine * 40,
    start_line: startLine,
    start_col: 1,
    end_line: endLine,
    end_col: 2,
  };
}

function node(
  id: string,
  kind: NodeKind,
  name: string,
  qualifiedName: string,
  opts: {
    fileId?: string;
    parentId?: string;
    language?: string;
    startLine?: number;
    endLine?: number;
    signature?: string;
  } = {},
): NodeDto {
  return {
    id,
    kind,
    canonical_key: `${kind}:${qualifiedName}`,
    name,
    qualified_name: qualifiedName,
    workspace_id: WORKSPACE_ID,
    file_id: opts.fileId ?? null,
    parent_id: opts.parentId ?? null,
    language: opts.language ?? "rust",
    source_range:
      opts.startLine !== undefined
        ? range(opts.startLine, opts.endLine ?? opts.startLine)
        : null,
    signature: opts.signature ?? null,
    content_hash: null,
    extractor_version: "mock-0.1.0",
    lifecycle_state: "current",
    created_at: NOW,
    updated_at: NOW,
  };
}

function edge(
  id: string,
  sourceId: string,
  targetId: string,
  edgeType: EdgeType,
): EdgeDto {
  return {
    id,
    source_id: sourceId,
    target_id: targetId,
    edge_type: edgeType,
    origin: "parser",
    fact_state: "current",
    verification: null,
    extractor_version: "mock-0.1.0",
    evidence: [],
    created_at: NOW,
    updated_at: NOW,
  };
}

// File nodes
const FILE_PLAYER = node("file-player", "file", "player.rs", "src/player.rs", {
  language: "rust",
});
const FILE_COMBAT = node("file-combat", "file", "combat.rs", "src/combat.rs", {
  language: "rust",
});
const FILE_HEALTH = node("file-health", "file", "health.rs", "src/health.rs", {
  language: "rust",
});
const FILE_BOSS = node("file-boss", "file", "boss.rs", "src/boss.rs", {
  language: "rust",
});
const FILE_TEST = node(
  "file-test-player-death",
  "file",
  "test_player_death.rs",
  "tests/test_player_death.rs",
  { language: "rust" },
);
// A tombstoned file (indexed earlier, deleted on disk) so the Files tree
// can demonstrate the removed/gray state.
const FILE_OLD_INPUT = node(
  "file-old-input",
  "file",
  "old_input.rs",
  "src/old_input.rs",
  { language: "rust" },
);
FILE_OLD_INPUT.lifecycle_state = "removed";

// Symbol nodes
const PLAYER = node("sym-player", "class", "Player", "Player", {
  fileId: "file-player",
  parentId: "file-player",
  startLine: 5,
  endLine: 40,
});
const PLAYER_TAKE_DAMAGE = node(
  "sym-player-take-damage",
  "method",
  "TakeDamage",
  "Player.TakeDamage",
  {
    fileId: "file-player",
    parentId: "sym-player",
    startLine: 12,
    endLine: 20,
    signature: "fn TakeDamage(&mut self, amount: f32)",
  },
);
const HEALTH_COMPONENT = node(
  "sym-health-component",
  "class",
  "HealthComponent",
  "HealthComponent",
  {
    fileId: "file-health",
    parentId: "file-health",
    startLine: 3,
    endLine: 30,
  },
);
const HEALTH_UPDATE = node(
  "sym-health-update",
  "method",
  "UpdateHealth",
  "HealthComponent.UpdateHealth",
  {
    fileId: "file-health",
    parentId: "sym-health-component",
    startLine: 8,
    endLine: 16,
    signature: "fn UpdateHealth(&mut self, delta: f32)",
  },
);
const COMBAT_SYSTEM = node(
  "sym-combat-system",
  "class",
  "CombatSystem",
  "CombatSystem",
  {
    fileId: "file-combat",
    parentId: "file-combat",
    startLine: 4,
    endLine: 44,
  },
);
const COMBAT_RESOLVE_HIT = node(
  "sym-combat-resolve-hit",
  "method",
  "ResolveHit",
  "CombatSystem.ResolveHit",
  {
    fileId: "file-combat",
    parentId: "sym-combat-system",
    startLine: 10,
    endLine: 24,
    signature: "fn ResolveHit(&self, attacker: &Entity, target: &mut Entity)",
  },
);
const BOSS_ATTACK = node(
  "sym-boss-attack",
  "method",
  "Attack",
  "Boss.Attack",
  {
    fileId: "file-boss",
    startLine: 14,
    endLine: 22,
    signature: "fn Attack(&mut self, target: &mut Player)",
  },
);
const TEST_PLAYER_DEATH = node(
  "sym-test-player-death",
  "test",
  "test_player_death",
  "test_player_death",
  {
    fileId: "file-test-player-death",
    parentId: "file-test-player-death",
    startLine: 6,
    endLine: 18,
    signature: "#[test] fn test_player_death()",
  },
);

export const MOCK_NODES: NodeDto[] = [
  FILE_PLAYER,
  FILE_COMBAT,
  FILE_HEALTH,
  FILE_BOSS,
  FILE_TEST,
  FILE_OLD_INPUT,
  PLAYER,
  PLAYER_TAKE_DAMAGE,
  HEALTH_COMPONENT,
  HEALTH_UPDATE,
  COMBAT_SYSTEM,
  COMBAT_RESOLVE_HIT,
  BOSS_ATTACK,
  TEST_PLAYER_DEATH,
];

export const MOCK_EDGES: EdgeDto[] = [
  // Technical / semantic edges required by the spec
  edge("e1", "sym-boss-attack", "sym-player-take-damage", "CALLS"),
  edge("e2", "sym-combat-resolve-hit", "sym-player-take-damage", "CALLS"),
  edge("e3", "sym-player-take-damage", "sym-health-update", "CALLS"),
  edge("e4", "sym-test-player-death", "sym-player-take-damage", "TESTS"),
  // Structural DEFINES edges (file -> symbol) so the map shows file grouping
  edge("e5", "file-player", "sym-player", "DEFINES"),
  edge("e6", "file-player", "sym-player-take-damage", "DEFINES"),
  edge("e7", "file-health", "sym-health-component", "DEFINES"),
  edge("e8", "file-health", "sym-health-update", "DEFINES"),
  edge("e9", "file-combat", "sym-combat-system", "DEFINES"),
  edge("e10", "file-combat", "sym-combat-resolve-hit", "DEFINES"),
  edge("e11", "file-test-player-death", "sym-test-player-death", "DEFINES"),
];

// ---------------------------------------------------------------------------
// Mock command handlers
// ---------------------------------------------------------------------------

function mockOpenWorkspace(): WorkspaceInfo {
  return {
    workspace_id: WORKSPACE_ID,
    root: "C:/mock/game",
    name: "game (mock)",
    indexed_commit: null,
    schema_version: CONTRACT_VERSION,
  };
}

function mockScanWorkspace(): string[] {
  return MOCK_NODES.filter((n) => n.kind === "file").map((n) => n.qualified_name);
}

function mockSearchNodes(query: SearchQuery): SearchHit[] {
  const text = query.text.trim().toLowerCase();
  const kinds = query.kinds.length > 0 ? query.kinds : null;
  const limit = query.limit > 0 ? query.limit : 50;
  if (text.length === 0) return [];
  return MOCK_NODES.filter((n) => (kinds ? kinds.includes(n.kind) : true))
    .map((n) => {
      let score = 0;
      if (n.name.toLowerCase() === text) score = 100;
      else if (n.name.toLowerCase().includes(text)) score = 60;
      else if (n.qualified_name.toLowerCase().includes(text)) score = 40;
      else if (n.canonical_key.toLowerCase().includes(text)) score = 10;
      return { node: n, score };
    })
    .filter((h) => h.score > 0)
    .sort((a, b) => b.score - a.score)
    .slice(0, limit);
}

function mockGetNeighborhood(query: NeighborhoodQuery): Neighborhood {
  const depth = Math.max(1, query.depth);
  const allowed = query.edge_types.length > 0 ? query.edge_types : null;
  const nodesById = new Map(MOCK_NODES.map((n) => [n.id, n]));
  const keep = new Set<string>([query.node_id]);
  const edges: EdgeDto[] = [];
  let frontier = [query.node_id];
  for (let d = 0; d < depth && frontier.length > 0; d += 1) {
    const next: string[] = [];
    for (const e of MOCK_EDGES) {
      if (allowed && !allowed.includes(e.edge_type)) continue;
      if (frontier.includes(e.source_id) || frontier.includes(e.target_id)) {
        if (!edges.some((x) => x.id === e.id)) edges.push(e);
        for (const id of [e.source_id, e.target_id]) {
          if (!keep.has(id) && nodesById.has(id)) {
            keep.add(id);
            next.push(id);
          }
        }
      }
    }
    frontier = next;
  }
  return {
    root_id: query.node_id,
    nodes: [...keep].map((id) => nodesById.get(id)).filter(
      (n): n is NodeDto => n !== undefined,
    ),
    edges,
    truncated: false,
  };
}

// ---------------------------------------------------------------------------
// Phase 3 handlers: files / children / node detail / source snippet
// ---------------------------------------------------------------------------

const MOCK_ROOT = "C:/mock/game";

/** Nodes whose on-disk content differs from the indexed hash (stale view). */
const MODIFIED_SINCE_INDEX = new Set(["sym-combat-resolve-hit"]);

function nodeById(id: string): NodeDto | undefined {
  return MOCK_NODES.find((n) => n.id === id);
}

function toFileEntry(n: NodeDto): FileEntry {
  const symbolCount = MOCK_EDGES.filter(
    (e) => e.edge_type === "DEFINES" && e.source_id === n.id,
  ).length;
  return {
    id: n.id,
    workspace_id: n.workspace_id,
    rel_path: n.qualified_name,
    name: n.name,
    language: n.language,
    content_hash: "mock",
    lifecycle_state: n.lifecycle_state,
    symbol_count: symbolCount,
    updated_at: n.updated_at,
  };
}

function mockListFiles(_query: ListFilesQuery): FileEntry[] {
  return MOCK_NODES.filter((n) => n.kind === "file")
    .map(toFileEntry)
    .sort((a, b) => a.rel_path.localeCompare(b.rel_path));
}

function mockListChildren(
  query: ChildrenQuery,
): { nodes: NodeDto[]; truncated: boolean } {
  const limit = query.limit > 0 ? query.limit : 100;
  const all = MOCK_NODES.filter((n) => n.parent_id === query.parent_id);
  return { nodes: all.slice(0, limit), truncated: all.length > limit };
}

/** File-centered graph: file node + its symbols + all edges touching them
 *  (incoming/outgoing) + external endpoints of those edges. Mirrors
 *  storage::file_subgraph: tombstoned file -> empty graph, limit caps edges. */
function mockGetFileGraph(query: FileGraphQuery): FileGraphResult {
  const file = nodeById(query.file_id);
  if (!file || file.kind !== "file") {
    throw new Error(`mock mode: no file "${query.file_id}"`);
  }
  if (file.lifecycle_state === "removed") {
    return { nodes: [], edges: [], truncated: false };
  }
  const limit = query.limit > 0 ? Math.min(query.limit, 500) : 100;
  // Membership: file node + live symbols owned by the file.
  const members = new Set<string>([file.id]);
  for (const n of MOCK_NODES) {
    if (
      n.file_id === file.id &&
      n.kind !== "file" &&
      n.lifecycle_state !== "removed"
    ) {
      members.add(n.id);
    }
  }
  // Edges touching the membership set (both endpoints alive), capped.
  const alive = new Set(
    MOCK_NODES.filter((n) => n.lifecycle_state !== "removed").map((n) => n.id),
  );
  const allEdges = MOCK_EDGES.filter(
    (e) =>
      e.fact_state !== "removed" &&
      alive.has(e.source_id) &&
      alive.has(e.target_id) &&
      (members.has(e.source_id) || members.has(e.target_id)),
  );
  const edges = allEdges.slice(0, limit);
  const truncated = allEdges.length > limit;
  // Response nodes: members + external endpoints of included edges (dedup).
  const outIds = new Set<string>(members);
  const nodes = MOCK_NODES.filter((n) => outIds.has(n.id));
  for (const e of edges) {
    for (const id of [e.source_id, e.target_id]) {
      if (!outIds.has(id)) {
        outIds.add(id);
        const n = nodeById(id);
        if (n && n.lifecycle_state !== "removed") nodes.push(n);
      }
    }
  }
  return { nodes, edges, truncated };
}

/** Synthesize plausible parser evidence for an edge from its source node. */
function evidenceFor(e: EdgeDto): EvidenceDto[] {
  const src = nodeById(e.source_id);
  const file = src?.file_id ? nodeById(src.file_id) : undefined;
  const srcRange = src?.source_range ?? range(1, 2);
  const where = file
    ? `${file.qualified_name}:${srcRange.start_line}`
    : "unknown location";
  return [
    {
      id: `ev-${e.id}`,
      edge_id: e.id,
      origin: e.origin,
      file_id: src?.file_id ?? null,
      range: srcRange,
      detail: `${e.edge_type} recorded at ${where}`,
      source_hash: "mock",
      observed_at: NOW,
    },
  ];
}

function mockGetNodeDetail(query: NodeDetailQuery): NodeDetail {
  const node = nodeById(query.node_id);
  if (!node) throw new Error(`mock mode: no node "${query.node_id}"`);
  const limit = query.limit > 0 ? query.limit : 20;
  const inAll = MOCK_EDGES.filter((e) => e.target_id === node.id);
  const outAll = MOCK_EDGES.filter((e) => e.source_id === node.id);
  const withEvidence = (e: EdgeDto): EdgeDto => ({
    ...e,
    evidence: evidenceFor(e),
  });
  const fileNode = node.file_id ? nodeById(node.file_id) : undefined;
  const file = fileNode && fileNode.kind === "file" ? toFileEntry(fileNode) : null;
  return {
    node,
    file,
    note: mockNotes.get(node.id) ?? null,
    incoming: inAll.slice(0, limit).map(withEvidence),
    outgoing: outAll.slice(0, limit).map(withEvidence),
    truncated: inAll.length > limit || outAll.length > limit,
    location:
      file && node.source_range
        ? { path: `${MOCK_ROOT}/${file.rel_path}`, line: node.source_range.start_line }
        : null,
  };
}

function toSnake(name: string): string {
  return name.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase();
}

/** Generate a plausible Rust snippet matching the node's signature/range. */
function snippetFor(n: NodeDto): string {
  const span = n.source_range
    ? Math.max(n.source_range.end_line - n.source_range.start_line + 1, 5)
    : 8;
  const callees = MOCK_EDGES.filter(
    (e) => e.source_id === n.id && e.edge_type === "CALLS",
  )
    .map((e) => nodeById(e.target_id)?.name)
    .filter((x): x is string => Boolean(x));
  const lines: string[] = [];
  switch (n.kind) {
    case "method":
    case "function": {
      lines.push(`${n.signature ?? `fn ${toSnake(n.name)}()`} {`);
      lines.push("    let mut state = self.state.lock().unwrap();");
      for (const callee of callees) {
        lines.push(`    self.engine.dispatch(&mut state, ${toSnake(callee)}());`);
      }
      lines.push("    state.dirty = true;");
      break;
    }
    case "test": {
      lines.push("#[test]");
      lines.push(`fn ${toSnake(n.name)}() {`);
      lines.push("    let mut subject = Subject::default();");
      lines.push("    subject.apply_default_setup();");
      lines.push("    assert!(subject.is_in_expected_state());");
      break;
    }
    case "class":
    case "trait":
    case "enum": {
      lines.push("#[derive(Debug, Default)]");
      lines.push(`pub struct ${n.name} {`);
      lines.push("    pub hp: f32,");
      lines.push("    pub speed: f32,");
      lines.push("    pub state: EntityState,");
      break;
    }
    case "file": {
      lines.push("use crate::engine::{Entity, EntityState};");
      lines.push("");
      lines.push(`//! ${n.name} — module entry point.`);
      break;
    }
    default: {
      lines.push(`// ${n.qualified_name}`);
      lines.push("// generated mock source");
      break;
    }
  }
  // Pad up to the indexed span, then close the block so the line count
  // matches [start_line .. end_line] exactly.
  const target = n.kind === "file" ? span : span - 1;
  while (lines.length < target) lines.push("    // …");
  if (n.kind !== "file") lines.push("}");
  return lines.join("\n") + "\n";
}

function mockGetSourceSnippet(query: SourceSnippetQuery): SourceSnippet {
  const node = nodeById(query.node_id);
  if (!node) throw new Error(`mock mode: no node "${query.node_id}"`);
  const fileNode = node.file_id ? nodeById(node.file_id) : undefined;
  const relPath =
    fileNode?.kind === "file"
      ? fileNode.qualified_name
      : node.kind === "file"
        ? node.qualified_name
        : "src/unknown.rs";
  const start = node.source_range?.start_line ?? 1;
  const end = node.source_range?.end_line ?? start + 7;
  return {
    node_id: node.id,
    rel_path: relPath,
    start_line: start,
    end_line: end,
    text: snippetFor(node),
    modified_since_index: MODIFIED_SINCE_INDEX.has(node.id),
  };
}

// ---------------------------------------------------------------------------
// App settings (contract v3): in-memory state for mock mode
// ---------------------------------------------------------------------------

const mockSettings: AppSettings = {
  contract_version: CONTRACT_VERSION,
  ast_index: false,
  auto_refresh: true,
};

function mockGetSettings(): AppSettings {
  return { ...mockSettings, contract_version: CONTRACT_VERSION };
}

function mockSetSettings(next: Partial<AppSettings>): AppSettings {
  if (typeof next.ast_index === "boolean") mockSettings.ast_index = next.ast_index;
  if (typeof next.auto_refresh === "boolean") mockSettings.auto_refresh = next.auto_refresh;
  return mockGetSettings();
}

// ---------------------------------------------------------------------------
// Node notes (contract v4): in-memory store for mock mode
// ---------------------------------------------------------------------------

const mockNotes = new Map<string, NodeNote>();

function mockSetNote(q: SetNodeNote): NodeNote | null {
  if (!nodeById(q.node_id)) throw new Error(`mock mode: no node "${q.node_id}"`);
  if (q.body.trim().length === 0) {
    mockNotes.delete(q.node_id);
    return null;
  }
  const prev = mockNotes.get(q.node_id);
  const note: NodeNote = {
    node_id: q.node_id,
    body: q.body,
    created_at: prev?.created_at ?? NOW,
    updated_at: NOW,
  };
  mockNotes.set(q.node_id, note);
  return note;
}

function mockGetNote(q: NodeNoteQuery): NodeNote | null {
  return mockNotes.get(q.node_id) ?? null;
}

function mockDeleteNote(q: NodeNoteQuery): boolean {
  return mockNotes.delete(q.node_id);
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5): in-memory threads for mock mode
// ---------------------------------------------------------------------------

interface MockThread {
  thread: AgentThread;
  messages: AgentMessage[];
}

let mockSeq = 0;
const mockNextId = (p: string) => `${p}-mock-${++mockSeq}`;
const mockNow = () => new Date().toISOString();

const mockThreads: MockThread[] = [
  {
    thread: {
      id: "th-mock-1",
      workspace_id: WORKSPACE_ID,
      title: "Who calls Player.takeDamage?",
      author: "IndexerBot",
      node_id: null,
      state: "open",
      unread: 1,
      last_seen_at: null,
      created_at: NOW,
      updated_at: NOW,
    },
    messages: [
      {
        id: "msg-mock-1",
        thread_id: "th-mock-1",
        author: "IndexerBot",
        author_kind: "agent",
        body: "I found 3 call sites of Player.takeDamage: combat_system, traps, boss_ai. Which of them are covered by tests?",
        created_at: NOW,
      },
      {
        id: "msg-mock-2",
        thread_id: "th-mock-1",
        author: "TestRunner",
        author_kind: "agent",
        body: "test_player.ts covers combat_system path only. traps and boss_ai have no assertions — changing the damage formula there is risky.",
        created_at: NOW,
      },
    ],
  },
  {
    thread: {
      id: "th-mock-2",
      workspace_id: WORKSPACE_ID,
      title: "Is audio/fade_out safe to rename?",
      author: "RefactorBot",
      node_id: null,
      state: "resolved",
      unread: 0,
      last_seen_at: NOW,
      created_at: NOW,
      updated_at: NOW,
    },
    messages: [
      {
        id: "msg-mock-3",
        thread_id: "th-mock-2",
        author: "RefactorBot",
        author_kind: "agent",
        body: "Renaming fade_out -> fade_to_black: any dynamic callers (string dispatch) I cannot see in the graph?",
        created_at: NOW,
      },
      {
        id: "msg-mock-4",
        thread_id: "th-mock-2",
        author: "Human",
        author_kind: "human",
        body: "No dynamic dispatch for audio in this project. Safe to rename.",
        created_at: NOW,
      },
    ],
  },
];

function mockListAgentThreads(): AgentThread[] {
  return mockThreads
    .map((t) => ({ ...t.thread }))
    .sort((a, b) => (a.updated_at < b.updated_at ? 1 : -1));
}

function mockGetAgentThread(q: AgentThreadQuery): AgentThreadDetail | null {
  const t = mockThreads.find((x) => x.thread.id === q.thread_id);
  if (!t) return null;
  const detail: AgentThreadDetail = {
    contract_version: CONTRACT_VERSION,
    thread: { ...t.thread, unread: 0 },
    messages: [...t.messages],
  };
  t.thread.unread = 0;
  t.thread.last_seen_at = mockNow();
  return detail;
}

function mockCreateAgentThread(q: CreateAgentThread): AgentThread {
  const title = (q.title ?? "").trim();
  const author = (q.author ?? "").trim();
  const body = (q.body ?? "").trim();
  if (!title || !author || !body) throw new Error("mock: title/author/body required");
  const kind = q.author_kind === "human" ? "human" : "agent";
  const id = mockNextId("th");
  const now = mockNow();
  const thread: AgentThread = {
    id,
    workspace_id: q.workspace_id || WORKSPACE_ID,
    title,
    author,
    node_id: q.node_id ?? null,
    state: "open",
    unread: 1,
    last_seen_at: null,
    created_at: now,
    updated_at: now,
  };
  mockThreads.push({
    thread,
    messages: [
      {
        id: mockNextId("msg"),
        thread_id: id,
        author,
        author_kind: kind,
        body,
        created_at: now,
      },
    ],
  });
  return { ...thread };
}

function mockPostAgentMessage(q: PostAgentMessage): AgentMessage {
  const t = mockThreads.find((x) => x.thread.id === q.thread_id);
  const author = (q.author ?? "").trim();
  const body = (q.body ?? "").trim();
  if (!t) throw new Error(`mock: no thread "${q.thread_id}"`);
  if (!author || !body) throw new Error("mock: author/body required");
  const kind = q.author_kind === "human" ? "human" : "agent";
  const msg: AgentMessage = {
    id: mockNextId("msg"),
    thread_id: t.thread.id,
    author,
    author_kind: kind,
    body,
    created_at: mockNow(),
  };
  t.messages.push(msg);
  t.thread.updated_at = msg.created_at;
  return msg;
}

function mockSetAgentThreadState(q: SetAgentThreadState): AgentThread {
  const t = mockThreads.find((x) => x.thread.id === q.thread_id);
  if (!t) throw new Error(`mock: no thread "${q.thread_id}"`);
  if (q.state !== "open" && q.state !== "resolved")
    throw new Error(`mock: bad state "${q.state}"`);
  t.thread.state = q.state;
  t.thread.updated_at = mockNow();
  return { ...t.thread };
}

function mockDeleteAgentThread(q: AgentThreadQuery): boolean {
  const i = mockThreads.findIndex((x) => x.thread.id === q.thread_id);
  if (i < 0) return false;
  mockThreads.splice(i, 1);
  return true;
}

// ---------------------------------------------------------------------------
// Agent presence (contract v6): in-memory heartbeat + claims for mock mode
// ---------------------------------------------------------------------------

function mockClaim(
  path: string,
  agent: string,
  note: string | null,
  ttlMins: number,
): AgentClaim {
  const now = Date.now();
  return {
    path,
    agent,
    note,
    claimed_at: new Date(now).toISOString(),
    expires_at: new Date(now + ttlMins * 60_000).toISOString(),
    active: true,
  };
}

/** Demo presence: two editing agents with live claims, one idle asker and
 *  one offline agent (heartbeat older than the 120 s presence TTL). */
const mockPresence: AgentPresence[] = [
  {
    agent: "IndexerBot",
    role: "indexer",
    status: "editing",
    last_seen_at: mockNow(),
    online: true,
    claims: [mockClaim("src/player.rs", "IndexerBot", "fix collision", 15)],
    file: "src/player.rs",
    line: 88,
    symbol: "Player::move_to",
  },
  {
    agent: "TestRunner",
    role: "tester",
    status: "editing",
    last_seen_at: mockNow(),
    online: true,
    claims: [
      mockClaim("tests/test_player_death.rs", "TestRunner", "assert death anim", 15),
      mockClaim("src/health.rs", "TestRunner", null, 15),
    ],
    file: "tests/test_player_death.rs",
    line: 24,
    symbol: null,
  },
  {
    agent: "RefactorBot",
    role: "refactorer",
    status: "asking",
    last_seen_at: mockNow(),
    online: true,
    claims: [],
  },
  {
    agent: "StaleBot",
    role: null,
    status: "idle",
    // Fixed old heartbeat: always offline (demonstrates the online filter).
    last_seen_at: "2025-01-01T00:00:00Z",
    online: false,
    claims: [],
  },
];

const mockActivity: AgentActivity[] = [
  { id: 3, agent: "TestRunner", action: "test", path: "tests/test_player_death.rs", line: null, note: "cargo test: 12 passed", at: mockNow() },
  { id: 2, agent: "IndexerBot", action: "edit", path: "src/player.rs", line: 88, note: "fix collision detection", at: mockNow() },
  { id: 1, agent: "IndexerBot", action: "claim", path: "src/player.rs", line: null, note: "fix collision", at: mockNow() },
];

function mockActivityList(): AgentActivity[] {
  return mockActivity.map((a) => ({ ...a }));
}

function mockPresenceList(): AgentPresence[] {
  // Heartbeats refresh so the demo stays "online" across a session.
  const fresh = mockNow();
  for (const a of mockPresence) {
    if (a.online) a.last_seen_at = fresh;
    for (const c of a.claims) c.active = true;
  }
  return mockPresence.map((a) => ({ ...a, claims: [...a.claims] }));
}

function mockAgentRelease(agent: string, path: string): boolean {
  const norm = path.replace(/\\/g, "/").toLowerCase();
  let removed = false;
  for (const a of mockPresence) {
    const before = a.claims.length;
    a.claims = a.claims.filter((c) => !(c.agent === agent && c.path === norm));
    if (a.claims.length !== before) removed = true;
    if (a.agent === agent && a.status === "editing" && a.claims.length === 0) {
      a.status = "idle";
    }
  }
  return removed;
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7): in-memory negotiations for mock mode
// ---------------------------------------------------------------------------

const mockRequests: AgentRequest[] = [
  {
    id: "req-mock-1",
    from_agent: "IndexerBot",
    to_agent: "Human",
    subject: "Можно переписать колбэки в src/player.rs?",
    path: "src/player.rs",
    state: "pending",
    verdict: null,
    limits: null,
    wait_until: null,
    wait_task: null,
    answered_by: null,
    answered_at: null,
    thread_id: null,
    created_at: mockNow(),
  },
  {
    id: "req-mock-2",
    from_agent: "TestRunner",
    to_agent: "IndexerBot",
    subject: "Пересобрать тесты на src/health.rs",
    path: "src/health.rs",
    state: "answered",
    verdict: "allow_with_limits",
    limits: "не менять публичный API HealthComponent",
    wait_until: null,
    wait_task: null,
    answered_by: "IndexerBot",
    answered_at: mockNow(),
    thread_id: null,
    created_at: mockNow(),
  },
];

function mockRequestList(includeClosed: boolean): AgentRequest[] {
  return mockRequests
    .filter((r) => includeClosed || r.state === "pending" || r.state === "answered")
    .map((r) => ({ ...r }))
    .sort((a, b) => (a.created_at < b.created_at ? 1 : -1));
}

function mockAgentAsk(q: {
  from: string;
  to: string | null;
  subject: string;
  path: string | null;
  note: string | null;
}): AgentRequest {
  const subject = q.subject.trim();
  if (!q.from.trim() || !subject) throw new Error("mock: from/subject required");
  const req: AgentRequest = {
    id: mockNextId("req"),
    from_agent: q.from.trim(),
    to_agent: q.to?.trim() ? q.to.trim() : null,
    subject,
    path: q.path?.trim() ? q.path.trim().toLowerCase() : null,
    state: "pending",
    verdict: null,
    limits: null,
    wait_until: null,
    wait_task: null,
    answered_by: null,
    answered_at: null,
    thread_id: null,
    created_at: mockNow(),
  };
  mockRequests.unshift(req);
  return { ...req };
}

function mockAgentAnswer(q: {
  requestId: string;
  by: string;
  verdict: string;
  limits: string | null;
  waitUntil: string | null;
  waitTask: string | null;
}): AgentRequest {
  const r = mockRequests.find((x) => x.id === q.requestId);
  if (!r) throw new Error(`mock: no request "${q.requestId}"`);
  if (r.state !== "pending") throw new Error("mock: request is not pending");
  const verdicts = ["allow", "deny", "allow_with_limits", "wait_until", "wait_until_done"];
  if (!verdicts.includes(q.verdict)) throw new Error(`mock: bad verdict "${q.verdict}"`);
  if (!q.by.trim()) throw new Error("mock: by_agent required");
  r.state = "answered";
  r.verdict = q.verdict;
  r.limits = q.limits;
  r.wait_until = q.waitUntil;
  r.wait_task = q.waitTask;
  r.answered_by = q.by.trim();
  r.answered_at = mockNow();
  return { ...r };
}

function mockRequestFulfill(requestId: string, _by: string): AgentRequest {
  const r = mockRequests.find((x) => x.id === requestId);
  if (!r) throw new Error(`mock: no request "${requestId}"`);
  if (r.state !== "answered" || r.verdict !== "wait_until_done")
    throw new Error("mock: only wait_until_done requests can be fulfilled");
  r.state = "fulfilled";
  return { ...r };
}

function mockRequestWithdraw(requestId: string, by: string): AgentRequest {
  const r = mockRequests.find((x) => x.id === requestId);
  if (!r) throw new Error(`mock: no request "${requestId}"`);
  if (r.state !== "pending") throw new Error("mock: only pending requests can be withdrawn");
  r.state = "withdrawn";
  r.answered_by = by.trim() || null;
  r.answered_at = mockNow();
  return { ...r };
}

// ---------------------------------------------------------------------------
// Peer sync (contract v9): in-memory engine stub for mock mode
// ---------------------------------------------------------------------------

interface MockSyncStatus {
  enabled: boolean;
  peer_url: string;
  last_run_at: string | null;
  last_error: string | null;
  last_pull: { threads: number; messages: number; notes: number; files: number } | null;
  last_push: { files: number; notes: number } | null;
  conflicts_open: number;
}

const mockSync: MockSyncStatus = {
  enabled: false,
  peer_url: "",
  last_run_at: null,
  last_error: null,
  last_pull: null,
  last_push: null,
  conflicts_open: 0,
};

const mockSyncConflicts = [
  {
    id: "conf-mock-1",
    rel_path: "src/player.rs",
    local_hash: "a1b2c3d4e5f60718",
    remote_hash: "9f8e7d6c5b4a3210",
    origin: "Masha",
    created_at: mockNow(),
  },
];
mockSync.conflicts_open = mockSyncConflicts.length;

function mockSyncNow(): MockSyncStatus {
  if (!mockSync.enabled || !mockSync.peer_url) {
    throw new Error("sync is disabled or peer_url is not set");
  }
  mockSync.last_run_at = mockNow();
  mockSync.last_error = null;
  mockSync.last_pull = { threads: 2, messages: 7, notes: 1, files: 3 };
  mockSync.last_push = { files: 2, notes: 1 };
  return { ...mockSync };
}

// ---------------------------------------------------------------------------
// MCP share (contract v8): in-memory virtual share server for mock mode
// ---------------------------------------------------------------------------

interface MockShareInfo {
  mode: "lan" | "ngrok";
  host: string;
  port: number;
  url: string;
  key: string;
  public_url: string | null;
  started_at: string;
}

let mockShare: MockShareInfo | null = null;

/** 6-char uppercase access code (letters+digits, unambiguous-looking). */
function mockShareKey(): string {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  let s = "";
  for (let i = 0; i < 6; i += 1) {
    s += alphabet[Math.floor(Math.random() * alphabet.length)];
  }
  return s;
}

function mockShareStart(mode: unknown, port: unknown): MockShareInfo {
  const m = mode === "ngrok" ? "ngrok" : "lan";
  const requested =
    typeof port === "number" && Number.isFinite(port) && port > 0
      ? Math.floor(port)
      : 8899;
  // Demo quirk mirroring the shell: port 80 is privileged and busy.
  if (requested < 1024) throw new Error(`порт ${requested} занят или недоступен`);
  if (m === "ngrok") {
    // Demo the real failure mode: without ngrok installed the shell errors.
    // In the mock we "have" ngrok, so the tunnel just comes up.
    mockShare = {
      mode: m,
      host: "127.0.0.1",
      port: requested,
      url: `http://127.0.0.1:${requested}/mcp`,
      key: mockShareKey(),
      public_url: "https://demo-tunnel.ngrok-free.dev/mcp",
      started_at: new Date().toISOString(),
    };
  } else {
    mockShare = {
      mode: m,
      host: "192.168.1.42",
      port: requested,
      url: `http://192.168.1.42:${requested}/mcp`,
      key: mockShareKey(),
      public_url: null,
      started_at: new Date().toISOString(),
    };
  }
  return { ...mockShare };
}

function mockShareConnect(url: unknown, code: unknown) {
  const u = typeof url === "string" ? url.trim() : "";
  const c = typeof code === "string" ? code.trim().toUpperCase() : "";
  if (!u) return { ok: false, error: "Укажите URL сервера друга", config: "" };
  if (!/^https?:\/\//i.test(u))
    return { ok: false, error: "URL должен начинаться с http:// или https://", config: "" };
  if (!c) return { ok: false, error: "Введите код доступа", config: "" };
  // Demo validation: a 22-char hex-looking URL or any reachable host passes;
  // a wrong-length code fails like the real handshake.
  if (c.length !== 6)
    return { ok: false, error: "Код доступа должен содержать 6 символов", config: "" };
  const name = (() => {
    try {
      return new URL(u).host;
    } catch {
      return u;
    }
  })();
  const config = JSON.stringify(
    {
      mcpServers: {
        [`friend-${name}`]: { url: u, headers: { "X-Share-Key": c } },
      },
    },
    null,
    2,
  );
  return { ok: true, config };
}

function mockShareScan(): {
  name: string;
  host: string;
  port: number;
  key_required: boolean;
}[] {
  // One simulated friend's share on the LAN.
  return [{ name: "Masha's FriendlyCode", host: "192.168.1.57", port: 8899, key_required: true }];
}

async function mockInvoke(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<unknown> {
  await Promise.resolve(); // keep the call async like real IPC
  switch (cmd) {
    case "pick_folder":
      // Mock mode has no native dialog: pretend the user picked the demo.
      return MOCK_ROOT;
    case "get_last_workspace":
      // Fresh demo session: nothing was opened before.
      return null;
    case "open_workspace":
      return mockOpenWorkspace();
    case "scan_workspace":
      return mockScanWorkspace();
    case "search_nodes": {
      const q = (args?.query ?? args) as unknown as SearchQuery;
      const search: SearchQuery = {
        contract_version: CONTRACT_VERSION,
        text: typeof q?.text === "string" ? q.text : "",
        kinds: Array.isArray(q?.kinds) ? q.kinds : [],
        limit: typeof q?.limit === "number" ? q.limit : 50,
      };
      return mockSearchNodes(search);
    }
    case "get_graph_overview": {
      // Real backend returns the top connected nodes; the mock answers with
      // the whole demo graph (it is small enough to be the overview itself).
      return { nodes: MOCK_NODES, edges: MOCK_EDGES, truncated: false };
    }
    case "get_neighborhood": {
      const q = (args?.query ?? args) as unknown as NeighborhoodQuery;
      const nq: NeighborhoodQuery = {
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
        depth: typeof q?.depth === "number" ? q.depth : 1,
        edge_types: Array.isArray(q?.edge_types) ? q.edge_types : [],
        limit: typeof q?.limit === "number" ? q.limit : 100,
      };
      return mockGetNeighborhood(nq);
    }
    case "list_files": {
      const q = (args?.query ?? args) as unknown as Partial<ListFilesQuery>;
      return mockListFiles({
        contract_version: CONTRACT_VERSION,
        workspace_id: typeof q?.workspace_id === "string" ? q.workspace_id : WORKSPACE_ID,
      });
    }
    case "list_children": {
      const q = (args?.query ?? args) as unknown as Partial<ChildrenQuery>;
      return mockListChildren({
        contract_version: CONTRACT_VERSION,
        parent_id: typeof q?.parent_id === "string" ? q.parent_id : "",
        limit: typeof q?.limit === "number" ? q.limit : 100,
      });
    }
    case "get_node_detail": {
      const q = (args?.query ?? args) as unknown as Partial<NodeDetailQuery>;
      return mockGetNodeDetail({
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
        limit: typeof q?.limit === "number" ? q.limit : 20,
      });
    }
    case "get_file_graph": {
      const q = (args?.query ?? args) as unknown as Partial<FileGraphQuery>;
      return mockGetFileGraph({
        contract_version: CONTRACT_VERSION,
        file_id: typeof q?.file_id === "string" ? q.file_id : "",
        limit: typeof q?.limit === "number" ? q.limit : 100,
      });
    }
    case "get_note": {
      const q = (args?.query ?? args) as unknown as Partial<NodeNoteQuery>;
      return mockGetNote({
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
      });
    }
    case "set_note": {
      const q = (args?.query ?? args) as unknown as Partial<SetNodeNote>;
      return mockSetNote({
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
        body: typeof q?.body === "string" ? q.body : "",
      });
    }
    case "delete_note": {
      const q = (args?.query ?? args) as unknown as Partial<NodeNoteQuery>;
      return mockDeleteNote({
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
      });
    }
    case "get_settings":
      return mockGetSettings();
    case "set_settings": {
      const q = (args?.settings ?? args) as unknown as Partial<AppSettings>;
      return mockSetSettings(q ?? {});
    }
    case "get_source_snippet": {
      const q = (args?.query ?? args) as unknown as Partial<SourceSnippetQuery>;
      return mockGetSourceSnippet({
        contract_version: CONTRACT_VERSION,
        node_id: typeof q?.node_id === "string" ? q.node_id : "",
      });
    }
    case "check_staleness":
      // Fresh mock session: the demo graph was just "scanned" — clean.
      return {
        contract_version: CONTRACT_VERSION,
        changed: 0,
        removed: 0,
        new_files: 0,
        touched: 0,
        indexed_total: MOCK_NODES.filter((n) => n.kind === "file").length,
        duration_ms: 1,
      };
    case "list_agent_threads":
      return mockListAgentThreads();
    case "get_agent_thread": {
      const q = (args?.query ?? args) as unknown as Partial<AgentThreadQuery>;
      return mockGetAgentThread({
        contract_version: CONTRACT_VERSION,
        thread_id: typeof q?.thread_id === "string" ? q.thread_id : "",
      });
    }
    case "create_agent_thread": {
      const q = (args?.query ?? args) as unknown as Partial<CreateAgentThread>;
      return mockCreateAgentThread({
        contract_version: CONTRACT_VERSION,
        workspace_id: typeof q?.workspace_id === "string" ? q.workspace_id : WORKSPACE_ID,
        title: typeof q?.title === "string" ? q.title : "",
        author: typeof q?.author === "string" ? q.author : "",
        author_kind: typeof q?.author_kind === "string" ? q.author_kind : null,
        node_id: typeof q?.node_id === "string" ? q.node_id : null,
        body: typeof q?.body === "string" ? q.body : "",
      });
    }
    case "post_agent_message": {
      const q = (args?.query ?? args) as unknown as Partial<PostAgentMessage>;
      return mockPostAgentMessage({
        contract_version: CONTRACT_VERSION,
        thread_id: typeof q?.thread_id === "string" ? q.thread_id : "",
        author: typeof q?.author === "string" ? q.author : "",
        author_kind: typeof q?.author_kind === "string" ? q.author_kind : null,
        body: typeof q?.body === "string" ? q.body : "",
      });
    }
    case "mark_agent_thread_seen": {
      const q = (args?.query ?? args) as unknown as Partial<AgentThreadQuery>;
      const t = mockThreads.find((x) => x.thread.id === q.thread_id);
      if (!t) return false;
      t.thread.unread = 0;
      t.thread.last_seen_at = mockNow();
      return true;
    }
    case "set_agent_thread_state": {
      const q = (args?.query ?? args) as unknown as Partial<SetAgentThreadState>;
      return mockSetAgentThreadState({
        contract_version: CONTRACT_VERSION,
        thread_id: typeof q?.thread_id === "string" ? q.thread_id : "",
        state: typeof q?.state === "string" ? q.state : "",
      });
    }
    case "delete_agent_thread": {
      const q = (args?.query ?? args) as unknown as Partial<AgentThreadQuery>;
      return mockDeleteAgentThread({
        contract_version: CONTRACT_VERSION,
        thread_id: typeof q?.thread_id === "string" ? q.thread_id : "",
      });
    }
    case "presence_list":
      return mockPresenceList();
    case "activity_list":
      return mockActivityList();
    case "open_in_editor":
      return "mock";
    case "agent_release": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockAgentRelease(
        typeof q?.agent === "string" ? q.agent : "",
        typeof q?.path === "string" ? q.path : "",
      );
    }
    case "request_list": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockRequestList(q?.include_closed === true);
    }
    case "agent_ask": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockAgentAsk({
        from: typeof q?.from_agent === "string" ? q.from_agent : "",
        to: typeof q?.to_agent === "string" ? q.to_agent : null,
        subject: typeof q?.subject === "string" ? q.subject : "",
        path: typeof q?.path === "string" ? q.path : null,
        note: typeof q?.note === "string" ? q.note : null,
      });
    }
    case "agent_answer": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockAgentAnswer({
        requestId: typeof q?.request_id === "string" ? q.request_id : "",
        by: typeof q?.by_agent === "string" ? q.by_agent : "",
        verdict: typeof q?.verdict === "string" ? q.verdict : "",
        limits: typeof q?.limits === "string" ? q.limits : null,
        waitUntil: typeof q?.wait_until === "string" ? q.wait_until : null,
        waitTask: typeof q?.wait_task === "string" ? q.wait_task : null,
      });
    }
    case "request_fulfill": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockRequestFulfill(
        typeof q?.request_id === "string" ? q.request_id : "",
        typeof q?.by_agent === "string" ? q.by_agent : "",
      );
    }
    case "request_withdraw": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      return mockRequestWithdraw(
        typeof q?.request_id === "string" ? q.request_id : "",
        typeof q?.by_agent === "string" ? q.by_agent : "",
      );
    }
    case "share_start": {
      return mockShareStart(args?.mode, args?.port);
    }
    case "share_stop":
      mockShare = null;
      return null;
    case "share_status":
      return mockShare ? { ...mockShare } : null;
    case "share_connect":
      return mockShareConnect(args?.url, args?.code);
    case "share_scan":
      return mockShareScan();
    case "sync_status":
      return { ...mockSync };
    case "sync_set_config": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      if (typeof q?.peer_url === "string") mockSync.peer_url = q.peer_url.trim();
      if (typeof q?.enabled === "boolean") mockSync.enabled = q.enabled;
      return null;
    }
    case "sync_now":
      mockSyncNow();
      return null;
    case "sync_conflicts":
      return mockSyncConflicts.map((c) => ({ ...c }));
    case "sync_resolve": {
      const q = (args?.query ?? args) as unknown as Record<string, unknown>;
      const id = typeof q?.id === "string" ? q.id : "";
      const i = mockSyncConflicts.findIndex((c) => c.id === id);
      if (i < 0) throw new Error(`mock: no conflict "${id}"`);
      mockSyncConflicts.splice(i, 1);
      mockSync.conflicts_open = mockSyncConflicts.length;
      return null;
    }
    default:
      throw new Error(`mock mode: unknown command "${cmd}"`);
  }
}
