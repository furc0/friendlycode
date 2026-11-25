// Thin invoke wrapper over Tauri IPC with a self-contained mock mode.
// When window.__TAURI__ is absent (plain `vite dev`/`vite build` without the
// Rust shell) every known command is answered from an in-memory sample graph
// so the UI builds and runs standalone.

import {
  CONTRACT_VERSION,
  type EdgeDto,
  type EdgeType,
  type Neighborhood,
  type NeighborhoodQuery,
  type NodeDto,
  type NodeKind,
  type SearchHit,
  type SearchQuery,
  type WorkspaceInfo,
} from "../types/contract";

// ---------------------------------------------------------------------------
// Tauri bridge
// ---------------------------------------------------------------------------

interface TauriGlobal {
  core?: {
    invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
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

async function mockInvoke(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<unknown> {
  await Promise.resolve(); // keep the call async like real IPC
  switch (cmd) {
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
    default:
      throw new Error(`mock mode: unknown command "${cmd}"`);
  }
}
