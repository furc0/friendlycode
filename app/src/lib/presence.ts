// Agent presence helpers (contract v6): polling hook, path normalization
// and stable per-agent colors for map markers / the online panel.
//
// Presence is fetched for the WHOLE workspace at once (presence_list) and
// polled on the same 5 s cadence as the Agent Talk unread badge — markers
// on the map never depend on which node is currently selected or opened.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type AgentActivity,
  type AgentClaim,
  type AgentPresence,
  type AgentRequest,
} from "../types/contract";
import { invoke } from "./tauri";

/** Poll interval — same 5 s cadence as the Agent Talk unread polling. */
export const PRESENCE_POLL_MS = 5000;

/** Normalize a path for claim matching: lowercase, forward slashes,
 *  no leading "./" or "/" (claims from the core are already normalized;
 *  node qualified names may differ in separators/case). */
export function normPath(p: string): string {
  return p
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/^\/+/, "")
    .toLowerCase();
}

/** FNV-1a string hash -> stable hue for an agent name. */
function hueOf(agent: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < agent.length; i += 1) {
    h ^= agent.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return Math.abs(h) % 360;
}

/** Stable color per agent name (same name -> same color everywhere). */
export function agentColor(agent: string): string {
  return `hsl(${hueOf(agent)}, 72%, 62%)`;
}

/** 1-2 letter initials for the map badge: camelCase word starts,
 *  otherwise the first letter. */
export function agentInitials(agent: string): string {
  const parts = agent.split(/[^A-Za-z0-9]+/).filter(Boolean);
  if (parts.length >= 2) {
    return (parts[0][0] + parts[1][0]).toUpperCase();
  }
  const m = agent.match(/[A-Z]/g);
  if (m && m.length >= 2) return (m[0] + m[1]).toUpperCase();
  return agent.slice(0, 1).toUpperCase();
}

/** Parse a core timestamp (SQLite "YYYY-MM-DD HH:MM:SS" UTC or ISO) to ms. */
function parseSeen(iso: string): number {
  const s = iso.includes("T") ? iso : iso.replace(" ", "T");
  const t = Date.parse(s.endsWith("Z") || s.includes("+") ? s : s + "Z");
  return Number.isNaN(t) ? 0 : t;
}

/** Age of a heartbeat in whole seconds (for "виден N с назад" labels). */
export function seenSeconds(iso: string, now: number = Date.now()): number {
  const t = parseSeen(iso);
  if (!t) return 0;
  return Math.max(0, Math.round((now - t) / 1000));
}

/** Active (unexpired) claims of an agent. */
export function activeClaims(p: AgentPresence): AgentClaim[] {
  return p.claims.filter((c) => c.active);
}

export interface PresenceState {
  /** Everyone who ever heartbeated, most recently seen first. */
  agents: AgentPresence[];
  /** online === true count (heartbeat fresher than 120 s). */
  onlineCount: number;
  /** normalized rel path -> claims currently held on it (any agent). */
  claimsByPath: Map<string, AgentClaim[]>;
  /** Re-fetch now (after a release, or on demand). */
  refresh: () => Promise<void>;
}

/** Poll workspace presence while `workspaceId` is set. */
export function usePresence(workspaceId: string | null): PresenceState {
  const [agents, setAgents] = useState<AgentPresence[]>([]);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    if (!workspaceId) return;
    try {
      const list = await invoke<AgentPresence[]>("presence_list", {
        query: { contract_version: CONTRACT_VERSION, workspace_id: workspaceId },
      });
      if (!cancelledRef.current) setAgents(Array.isArray(list) ? list : []);
    } catch {
      // Shell without the presence command (or db not ready): no markers.
      if (!cancelledRef.current) setAgents([]);
    }
  }, [workspaceId]);

  useEffect(() => {
    cancelledRef.current = false;
    if (!workspaceId) {
      setAgents([]);
      return;
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), PRESENCE_POLL_MS);
    return () => {
      cancelledRef.current = true;
      window.clearInterval(timer);
    };
  }, [workspaceId, refresh]);

  const onlineCount = useMemo(
    () => agents.filter((a) => a.online).length,
    [agents],
  );

  const claimsByPath = useMemo(() => {
    const m = new Map<string, AgentClaim[]>();
    for (const a of agents) {
      for (const c of a.claims) {
        if (!c.active) continue;
        const key = normPath(c.path);
        const list = m.get(key);
        if (list) list.push(c);
        else m.set(key, [c]);
      }
    }
    return m;
  }, [agents]);

  return { agents, onlineCount, claimsByPath, refresh };
}

/** Force-release a claim (human override; hello/claim go through MCP). */
export async function releaseClaim(
  workspaceId: string,
  agent: string,
  path: string,
): Promise<boolean> {
  return invoke<boolean>("agent_release", {
    query: {
      contract_version: CONTRACT_VERSION,
      workspace_id: workspaceId,
      agent,
      path,
    },
  });
}

// ---------------------------------------------------------------------------
// Agent activity journal (migration 0009): what each agent is doing
// ---------------------------------------------------------------------------

/** Open a file in the editor (VS Code with line jump, OS fallback). */
export async function openInEditor(path: string, line?: number | null): Promise<string> {
  return invoke<string>("open_in_editor", { path, line: line ?? null });
}

export interface ActivityState {
  /** Journal entries, newest first (all agents). */
  entries: AgentActivity[];
  /** Entries grouped by agent name. */
  byAgent: Map<string, AgentActivity[]>;
  refresh: () => Promise<void>;
}

/** Poll the activity journal while `workspaceId` is set. */
export function useActivity(workspaceId: string | null): ActivityState {
  const [entries, setEntries] = useState<AgentActivity[]>([]);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    if (!workspaceId) return;
    try {
      const list = await invoke<AgentActivity[]>("activity_list", {
        query: { contract_version: CONTRACT_VERSION, workspace_id: workspaceId, limit: 100 },
      });
      if (!cancelledRef.current) setEntries(Array.isArray(list) ? list : []);
    } catch {
      if (!cancelledRef.current) setEntries([]);
    }
  }, [workspaceId]);

  useEffect(() => {
    cancelledRef.current = false;
    if (!workspaceId) {
      setEntries([]);
      return;
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), PRESENCE_POLL_MS);
    return () => {
      cancelledRef.current = true;
      window.clearInterval(timer);
    };
  }, [workspaceId, refresh]);

  const byAgent = useMemo(() => {
    const m = new Map<string, AgentActivity[]>();
    for (const e of entries) {
      const list = m.get(e.agent);
      if (list) list.push(e);
      else m.set(e.agent, [e]);
    }
    return m;
  }, [entries]);

  return { entries, byAgent, refresh };
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7): ask before you touch
// ---------------------------------------------------------------------------

/** Ask an agent for permission to work on a file/task (agent_ask). */
export async function askAgent(q: {
  workspaceId: string;
  from: string;
  to?: string | null;
  subject: string;
  path?: string | null;
  note?: string | null;
}): Promise<AgentRequest> {
  return invoke<AgentRequest>("agent_ask", {
    query: {
      contract_version: CONTRACT_VERSION,
      workspace_id: q.workspaceId,
      from_agent: q.from,
      to_agent: q.to ?? null,
      subject: q.subject,
      path: q.path ?? null,
      note: q.note ?? null,
    },
  });
}

/** Answer a pending request with a binding verdict (agent_answer). */
export async function answerRequest(q: {
  requestId: string;
  by: string;
  verdict: string;
  limits?: string | null;
  waitUntil?: string | null;
  waitTask?: string | null;
}): Promise<AgentRequest> {
  return invoke<AgentRequest>("agent_answer", {
    query: {
      contract_version: CONTRACT_VERSION,
      request_id: q.requestId,
      by_agent: q.by,
      verdict: q.verdict,
      limits: q.limits ?? null,
      wait_until: q.waitUntil ?? null,
      wait_task: q.waitTask ?? null,
    },
  });
}

/** Mark a wait_until_done request fulfilled (request_fulfill). */
export async function fulfillRequest(
  requestId: string,
  by: string,
): Promise<AgentRequest> {
  return invoke<AgentRequest>("request_fulfill", {
    query: {
      contract_version: CONTRACT_VERSION,
      request_id: requestId,
      by_agent: by,
    },
  });
}

/** Withdraw one's own request (request_withdraw). */
export async function withdrawRequest(
  requestId: string,
  by: string,
): Promise<AgentRequest> {
  return invoke<AgentRequest>("request_withdraw", {
    query: {
      contract_version: CONTRACT_VERSION,
      request_id: requestId,
      by_agent: by,
    },
  });
}

export interface RequestsState {
  /** Live requests (pending/answered), newest first. */
  requests: AgentRequest[];
  /** Requests waiting for an answer (drives the tab badge). */
  pendingCount: number;
  /** Agent names that have a pending request (⏳ in the online panel). */
  pendingAgents: Set<string>;
  /** Re-fetch now (after asking or answering). */
  refresh: () => Promise<void>;
}

/** Poll live negotiation requests while `workspaceId` is set — same 5 s
 *  cadence as presence/threads. Polled app-wide so the pending badge and
 *  the ⏳ markers work while the dialog is closed. */
export function useRequests(workspaceId: string | null): RequestsState {
  const [requests, setRequests] = useState<AgentRequest[]>([]);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    if (!workspaceId) return;
    try {
      const list = await invoke<AgentRequest[]>("request_list", {
        query: {
          contract_version: CONTRACT_VERSION,
          workspace_id: workspaceId,
          agent: null,
          include_closed: false,
        },
      });
      if (!cancelledRef.current) setRequests(Array.isArray(list) ? list : []);
    } catch {
      // Shell without the requests command (or db not ready): no requests.
      if (!cancelledRef.current) setRequests([]);
    }
  }, [workspaceId]);

  useEffect(() => {
    cancelledRef.current = false;
    if (!workspaceId) {
      setRequests([]);
      return;
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), PRESENCE_POLL_MS);
    return () => {
      cancelledRef.current = true;
      window.clearInterval(timer);
    };
  }, [workspaceId, refresh]);

  const pendingCount = useMemo(
    () => requests.filter((r) => r.state === "pending").length,
    [requests],
  );

  const pendingAgents = useMemo(() => {
    const s = new Set<string>();
    for (const r of requests) {
      if (r.state === "pending") s.add(r.from_agent);
    }
    return s;
  }, [requests]);

  return { requests, pendingCount, pendingAgents, refresh };
}
