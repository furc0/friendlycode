// Agent presence helpers (contract v6): polling hook, path normalization
// and stable per-agent colors for map markers / the online panel.
//
// Presence is fetched for the WHOLE workspace at once (presence_list) and
// polled on the same 5 s cadence as the Agent Talk unread badge — markers
// on the map never depend on which node is currently selected or opened.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type AgentClaim,
  type AgentPresence,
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
