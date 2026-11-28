// MCP share helpers (contract v8): expose the local MCP server to a friend
// over the LAN (or an ngrok tunnel), scan for shares, connect to a remote
// share and get a ready-to-paste MCP client config.
//
// The shell agent implements share_start/stop/status/connect/scan; in mock
// mode (lib/tauri.ts) every command is answered from in-memory state so the
// whole flow — start/stop, access code, LAN scan, connect + config — works
// standalone in `vite dev`.

import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "./tauri";

/** Poll interval — same 5 s cadence as presence/requests polling. */
export const SHARE_POLL_MS = 5000;

export type ShareMode = "lan" | "ngrok";

/** Live share server info (null while nothing is shared). */
export interface ShareInfo {
  mode: ShareMode;
  host: string;
  port: number;
  url: string;
  /** 6-char access code the friend must enter. */
  key: string;
  /** Public ngrok URL (null in LAN mode). */
  public_url: string | null;
  started_at: string;
}

/** A share discovered on the LAN via UDP broadcast. */
export interface DiscoveredShare {
  name: string;
  host: string;
  port: number;
  key_required: boolean;
}

/** Result of connecting to a friend's share: config is a JSON snippet for
 *  the local MCP client config (claude_desktop_config.json and friends). */
export interface ShareConnectResult {
  ok: boolean;
  error?: string;
  config: string;
}

/** Start sharing the MCP server (LAN or ngrok tunnel). Throws on failure
 *  (port busy beyond retries, ngrok not installed, ...). */
export async function shareStart(
  mode: ShareMode,
  port?: number | null,
): Promise<ShareInfo> {
  return invoke<ShareInfo>("share_start", {
    mode,
    port: port ?? null,
  });
}

/** Stop the share server (idempotent). */
export async function shareStop(): Promise<void> {
  await invoke<void>("share_stop");
}

/** Current share info, or null when not shared. */
export async function shareStatus(): Promise<ShareInfo | null> {
  return invoke<ShareInfo | null>("share_status");
}

/** Connect to a friend's share with the access code; on success returns a
 *  ready MCP config JSON to paste into the client. */
export async function shareConnect(
  url: string,
  code: string,
): Promise<ShareConnectResult> {
  return invoke<ShareConnectResult>("share_connect", { url, code });
}

/** Scan the LAN for shared MCP servers (UDP discovery). */
export async function shareScan(timeoutMs?: number): Promise<DiscoveredShare[]> {
  const list = await invoke<DiscoveredShare[]>("share_scan", {
    timeout_ms: timeoutMs ?? null,
  });
  return Array.isArray(list) ? list : [];
}

export interface ShareState {
  /** Live share info (null = not shared). */
  info: ShareInfo | null;
  /** Re-fetch now (right after start/stop, so the UI updates instantly). */
  refresh: () => Promise<void>;
}

/** Poll share_status while the app runs — the header dot and the map
 *  marker work regardless of which dialog is open (same pattern as
 *  usePresence/useRequests in lib/presence.ts). */
export function useShare(): ShareState {
  const [info, setInfo] = useState<ShareInfo | null>(null);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    try {
      const s = await shareStatus();
      if (!cancelledRef.current) setInfo(s ?? null);
    } catch {
      // Shell without the share command: the feature is simply off.
      if (!cancelledRef.current) setInfo(null);
    }
  }, []);

  useEffect(() => {
    cancelledRef.current = false;
    void refresh();
    const timer = window.setInterval(() => void refresh(), SHARE_POLL_MS);
    return () => {
      cancelledRef.current = true;
      window.clearInterval(timer);
    };
  }, [refresh]);

  return { info, refresh };
}

/** Copy text to the clipboard; returns whether it worked (the UI flashes a
 *  "copied" hint on success — clipboard API may be unavailable). */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
