// Peer sync (contract v9) helpers: status polling, config, manual run and
// conflict resolution. The engine (sync_* commands) is implemented by another
// agent in the Rust shell; the UI is built against the fixed command names
// below and must survive their absence: every invoke error is caught here and
// surfaced as `unavailable` — the panel shows a "engine unavailable" stub
// instead of crashing React.

import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "./tauri";

/** Poll cadence for sync_status while the panel is mounted (10 s). */
export const SYNC_POLL_MS = 10_000;

/** Counters of the last pull/push run (contract v9 sync_status). */
export interface SyncPullStats {
  threads: number;
  messages: number;
  notes: number;
  files: number;
}

export interface SyncPushStats {
  files: number;
  notes: number;
}

/** sync_status() payload. */
export interface SyncStatus {
  enabled: boolean;
  peer_url: string;
  last_run_at: string | null;
  last_error: string | null;
  last_pull: SyncPullStats | null;
  last_push: SyncPushStats | null;
  conflicts_open: number;
}

/** sync_conflicts({state:"open"}) row. */
export interface SyncConflict {
  id: string;
  rel_path: string;
  local_hash: string;
  remote_hash: string;
  origin: string;
  created_at: string;
}

/** sync_status — throws when the engine command is missing. */
export async function syncStatus(): Promise<SyncStatus> {
  return invoke<SyncStatus>("sync_status");
}

/** Save the peer endpoint + identity and the on/off switch. */
export async function syncSetConfig(q: {
  peer_url: string;
  peer_key: string;
  enabled: boolean;
  self_name: string;
}): Promise<void> {
  await invoke<void>("sync_set_config", {
    peer_url: q.peer_url,
    peer_key: q.peer_key,
    enabled: q.enabled,
    self_name: q.self_name,
  });
}

/** Trigger a sync run right now (the engine debounces/dedupes internally). */
export async function syncNow(): Promise<void> {
  await invoke<void>("sync_now");
}

/** List conflicts in the given state (currently only "open" is used). */
export async function syncConflicts(
  state: "open" = "open",
): Promise<SyncConflict[]> {
  const list = await invoke<SyncConflict[]>("sync_conflicts", { state });
  return Array.isArray(list) ? list : [];
}

/** Resolve one conflict: keep my version or take the peer's. */
export async function syncResolve(
  id: string,
  choice: "mine" | "theirs",
): Promise<void> {
  await invoke<void>("sync_resolve", { id, choice });
}

export interface SyncState {
  /** Last successful sync_status (null until the first successful poll). */
  status: SyncStatus | null;
  /** True when sync_* commands are missing/failing (engine not built yet). */
  unavailable: boolean;
  /** Refresh now (right after save/now/resolve so the UI updates instantly). */
  refresh: () => Promise<void>;
}

/**
 * Poll sync_status every SYNC_POLL_MS while mounted. The interval is always
 * cleared in the effect cleanup; errors never reject outward — they only flip
 * `unavailable` so the header dot goes gray/red and the panel shows the stub.
 */
export function useSync(active: boolean): SyncState {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    try {
      const s = await syncStatus();
      if (!cancelledRef.current) {
        setStatus(s ?? null);
        setUnavailable(false);
      }
    } catch {
      // Engine command not implemented yet (or IPC failed): feature off.
      if (!cancelledRef.current) setUnavailable(true);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    cancelledRef.current = false;
    void refresh();
    const timer = window.setInterval(() => void refresh(), SYNC_POLL_MS);
    return () => {
      cancelledRef.current = true;
      window.clearInterval(timer);
    };
  }, [active, refresh]);

  return { status, unavailable, refresh };
}
