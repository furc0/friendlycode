import { useCallback, useEffect, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type FileGraphResult,
  type IndexEvent,
  type Neighborhood,
  type NodeDto,
  type OpenWorkspace,
  type StalenessReport,
  type WorkspaceInfo,
} from "./types/contract";

type Overview = { nodes: NodeDto[]; edges: EdgeDto[]; truncated: boolean };

/**
 * App settings (contract v3 AppSettings). The type lives here until the
 * backend agent lands it in contract.ts — the UI must build against both.
 */
interface AppSettings {
  contract_version: number;
  ast_index: boolean;
  auto_refresh: boolean;
}
const DEFAULT_SETTINGS: AppSettings = {
  contract_version: CONTRACT_VERSION,
  ast_index: false,
  auto_refresh: true,
};
import { invoke, isTauri, listenIndexEvent, MOCK_EDGES, MOCK_NODES } from "./lib/tauri";
import { usePresence, useActivity, useRequests } from "./lib/presence";
import { useShare } from "./lib/share";
import { useSync } from "./lib/sync";
import { useI18n } from "./lib/i18n";
import { LeftPanel } from "./components/LeftPanel";
import { CenterMap } from "./components/CenterMap";
import { RightPanel } from "./components/RightPanel";
import { BottomPanel, type TimedEvent } from "./components/BottomPanel";
import { AgentTalk, useTalkUnread, type TalkTab } from "./components/AgentTalk";
import { SharePanel, type ShareTab } from "./components/SharePanel";

const WORKSPACE_PATH = "C:/mock/game";

export default function App() {
  const { t, toggle } = useI18n();
  const [workspace, setWorkspace] = useState<WorkspaceInfo | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  // Real shell with no workspace opened yet -> show the welcome screen.
  const [welcome, setWelcome] = useState(false);
  const [lastPath, setLastPath] = useState<string | null>(null);
  // "full" = whole-project overview until the first selection; "neighborhood"
  // = relation branches layered on top of it. Selections NEVER re-center the
  // map: every expansion grows a cluster AROUND the clicked node, so the
  // base map stays exactly where the user left it.
  const modeRef = useRef<"full" | "neighborhood">("full");
  // Latest nodes/edges for expansion logic without stale closures.
  const nodesRef = useRef<NodeDto[]>([]);
  const edgesRef = useRef<EdgeDto[]>([]);
  // Monotonic id of the last expansion request (out-of-order response guard).
  const expandSeqRef = useRef(0);
  // child id -> parent id for nodes added by an expansion: a node clicked
  // INSIDE an expanded branch grows the next level around itself (the
  // explored path stays visible); a click outside any branch grows a new one.
  // Kept in state (copied on change) so the map re-layouts on every update.
  const parentOfRef = useRef(new Map<string, string>());
  const [parentOf, setParentOf] = useState<Map<string, string>>(
    () => new Map(),
  );
  // Ids that belong to the base overview (ring nodes): when a branch is
  // replaced they return to the ring instead of vanishing from the map.
  const baseIdsRef = useRef<Set<string>>(new Set());
  // Current workspace id for loadOverview (avoids stale closures).
  const workspaceIdRef = useRef<string | null>(null);
  const [nodes, setNodes] = useState<NodeDto[]>([]);
  const [edges, setEdges] = useState<EdgeDto[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [rootId, setRootId] = useState<string | null>(null);
  // True while the map root is a file (drives the breadcrumb label).
  const [rootIsFile, setRootIsFile] = useState(false);
  const [neighborhoodBusy, setNeighborhoodBusy] = useState(false);
  const [neighborhoodError, setNeighborhoodError] = useState<string | null>(null);
  const [events, setEvents] = useState<TimedEvent[]>([]);
  // Staleness probe (migration 0005): non-null with drift > 0 shows the
  // "index is outdated" banner with a one-click re-index action.
  const [staleness, setStaleness] = useState<StalenessReport | null>(null);
  const [helpOpen, setHelpOpen] = useState(false);
  // Agent talk (contract v5): dialog where project agents ask each other.
  const [talkOpen, setTalkOpen] = useState(
    () =>
      typeof window !== "undefined" &&
      (new URLSearchParams(window.location.search).get("talk") === "1" ||
        new URLSearchParams(window.location.search).get("ptab") === "online" ||
        new URLSearchParams(window.location.search).get("ptab") === "requests"),
  );
  const talkUnread = useTalkUnread(workspace?.workspace_id ?? null);
  // Agent presence (contract v6): who is online and which files they edit.
  // Polled for the whole workspace (5 s) — map markers and the header
  // indicator work regardless of the selected node or the dialog state.
  const presence = usePresence(workspace?.workspace_id ?? null);
  const activity = useActivity(workspace?.workspace_id ?? null);
  // Agent requests (contract v7): live negotiations, polled on the same
  // 5 s cadence — the tab badge and ⏳ markers work while the dialog is shut.
  const requests = useRequests(workspace?.workspace_id ?? null);
  // MCP share (contract v8): live share info polled every 5 s — the header
  // dot and the map marker work while the panel is closed.
  const share = useShare();
  // Peer sync (contract v9): status polled every 10 s for the header
  // indicator (gray/green/red dot + conflicts badge). Errors are swallowed
  // inside useSync — while the engine is missing the dot just stays gray.
  const sync = useSync(true);
  const [shareTab, setShareTab] = useState<ShareTab>(
    typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("sync") === "1"
        ? "sync"
        : "share",
  );
  const [shareOpen, setShareOpen] = useState(
    () =>
      typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("share") === "1",
  );
  const [talkTab, setTalkTab] = useState<TalkTab>(
    typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("ptab") === "online"
      ? "online"
      : typeof window !== "undefined" &&
          new URLSearchParams(window.location.search).get("ptab") === "requests"
        ? "requests"
        : "threads",
  );
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  // Files related to the selected symbol (its file + incoming/outgoing
  // endpoints' files) — drives the highlight/branch expansion in LeftPanel.
  const [focusFileIds, setFocusFileIds] = useState<string[]>([]);
  // Ancestor chain of the selected symbol (file → modules → symbol): rows
  // the tree must auto-expand so the selection is visible where it lives.
  const [focusChain, setFocusChain] = useState<string[]>([]);
  const drillRef = useRef(false);
  const timers = useRef<number[]>([]);
  // Latest selection/mode for the auto-refresh reload (avoids stale closures).
  const selectedRef = useRef<string | null>(null);
  selectedRef.current = selectedId;
  // Latest graph for expandFrom (avoids stale closures inside async chains).
  nodesRef.current = nodes;
  edgesRef.current = edges;

  const pushEvent = useCallback((event: IndexEvent) => {
    setEvents((prev) => [...prev, { event, at: Date.now() }]);
  }, []);

  /** Probe index-vs-disk drift (real shell only); silently clears on error. */
  const probeStaleness = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const r = await invoke<StalenessReport>("check_staleness");
      setStaleness(r);
    } catch {
      setStaleness(null); // older shell without the command — no banner
    }
  }, []);

  // Replay an indexing timeline into the bottom panel (mock mode only —
  // the real shell streams genuine "index-event" payloads instead).
  const replayMockEvents = useCallback(
    (workspaceId: string, files: string[], started: number) => {
      pushEvent({
        type: "scan_started",
        workspace_id: workspaceId,
        total_files: files.length,
      });
      files.forEach((path, i) => {
        const t = window.setTimeout(() => {
          pushEvent({
            type: "file_indexed",
            workspace_id: workspaceId,
            path,
            done: i + 1,
            total: files.length,
          });
        }, 250 * (i + 1));
        timers.current.push(t);
      });
      const t = window.setTimeout(() => {
        pushEvent({
          type: "index_finished",
          workspace_id: workspaceId,
          run_id: "run-mock-1",
          indexed: files.length,
          failed: 0,
          duration_ms: Math.round(performance.now() - started),
        });
      }, 250 * (files.length + 1));
      timers.current.push(t);
    },
    [pushEvent],
  );

  /** Load the workspace graph overview into the map (real shell mode).
   *  ONLY the overview lives on the base map: merging every file node in
   *  created a second ring of thousands of nodes - pure noise that also
   *  killed rendering. Files still become clickable map nodes the moment
   *  they appear as endpoints of an expanded branch. */
  const loadOverview = useCallback(async () => {
    try {
      const ov = await invoke<Overview>("get_graph_overview", { limit: 80 });
      modeRef.current = "full";
      baseIdsRef.current = new Set(ov.nodes.map((n) => n.id));
      setNodes(ov.nodes);
      setEdges(ov.edges);
    } catch {
      // Overview is a convenience view: on failure the map simply stays
      // empty until the user selects a node (neighborhood still works).
    }
  }, []);

  /** Expand one node's relations as a cluster AROUND the node itself — the
   *  node never moves to the center. Fresh clicks replace the previous
   *  branch (unless the node lives inside the current branch: then the
   *  explored path stays and the new level grows around the node). */
  const expandFrom = useCallback(async (nodeId: string, drill: boolean) => {
    const reqId = ++expandSeqRef.current;
    setNeighborhoodBusy(true);
    setNeighborhoodError(null);
    setSelectedId(nodeId);
    setRootId(nodeId);
    setRootIsFile(false);
    try {
      const detail = await invoke<import("./types/contract").NodeDetail>(
        "get_node_detail",
        {
          query: { contract_version: CONTRACT_VERSION, node_id: nodeId, limit: 1 },
        },
      );
      const isFile = detail.node.kind === "file";
      setRootIsFile(isFile);
      let addNodes: NodeDto[];
      let addEdges: EdgeDto[];
      if (isFile) {
        // File: its symbols + every edge of every symbol + external ends.
        const fg = await invoke<FileGraphResult>("get_file_graph", {
          query: { contract_version: CONTRACT_VERSION, file_id: nodeId, limit: 150 },
        });
        addNodes = fg.nodes;
        addEdges = fg.edges;
      } else {
        const nb = await invoke<Neighborhood>("get_neighborhood", {
          query: {
            contract_version: CONTRACT_VERSION,
            node_id: nodeId,
            depth: 1,
            edge_types: [],
            limit: 120,
          },
        });
        addNodes = nb.nodes;
        addEdges = nb.edges;
      }
      if (reqId !== expandSeqRef.current) return;
      // Branch membership: a node already on the map belongs to the branch
      // it arrived with; only NEW nodes become children of this expansion.
      const current = nodesRef.current;
      const known = new Set(current.map((n) => n.id));
      const fresh = addNodes.filter((n) => !known.has(n.id));
      const nextParents = new Map(parentOfRef.current);
      for (const n of fresh) nextParents.set(n.id, nodeId);
      // RE-PARENTING: every neighbor returned by this expansion becomes a
      // CHILD of the clicked node — even a node already on the map from the
      // base overview or another branch. This is what makes a click EXPAND
      // a relation grid around the node (laid out outside the circle) instead
      // of merely highlighting edges between fixed ring positions. The
      // ancestor chain of the clicked node keeps its place: the explored
      // path stays stable and no parent/child cycle can form.
      const ancestors = new Set<string>();
      {
        let a: string | undefined = nodeId;
        for (let i = 0; a && i < 8; i += 1) {
          a = nextParents.get(a);
          if (a) ancestors.add(a);
        }
      }
      for (const n of addNodes) {
        if (n.id === nodeId || ancestors.has(n.id)) continue;
        nextParents.set(n.id, nodeId);
      }
      // Branch replacement: a fresh (non-drill) click drops the old
      // branch's exclusive nodes — the base map stays untouched.
      let keptNodes = current;
      let keptEdges = edgesRef.current;
      if (!drill) {
        const keep = new Set<string>([nodeId]);
        for (const child of nextParents.keys()) {
          if (child === nodeId) continue;
          // Belongs to the new branch only if its parent chain reaches
          // nodeId (parents are recorded before children, so one pass in
          // insertion order suffices).
          const p = nextParents.get(child)!;
          if (p === nodeId || keep.has(p)) keep.add(child);
        }
        const drop = new Set<string>();
        for (const n of current) {
          if (n.id === nodeId || keep.has(n.id)) continue;
          if (!nextParents.has(n.id)) continue;
          if (baseIdsRef.current.has(n.id)) {
            // Base overview node dragged into the collapsed branch: it
            // returns to the ring instead of disappearing from the map.
            nextParents.delete(n.id);
          } else {
            drop.add(n.id); // exclusive branch member
          }
        }
        if (drop.size > 0) {
          for (const id of drop) nextParents.delete(id);
          keptNodes = current.filter((n) => !drop.has(n.id));
          keptEdges = keptEdges.filter(
            (e) => !drop.has(e.source_id) && !drop.has(e.target_id),
          );
        }
      }
      const byId = new Map(keptNodes.map((n) => [n.id, n]));
      for (const n of addNodes) byId.set(n.id, n);
      const eById = new Map(keptEdges.map((e) => [e.id, e]));
      for (const e of addEdges) {
        // Only draw edges whose both ends are on the map.
        if (byId.has(e.source_id) && byId.has(e.target_id)) eById.set(e.id, e);
      }
      parentOfRef.current = nextParents;
      setParentOf(new Map(nextParents));
      const nextNodes = [...byId.values()];
      const nextEdges = [...eById.values()];
      // Sync refs immediately: the replay chain calls expandFrom again
      // before React re-renders, and each level must see the previous one.
      nodesRef.current = nextNodes;
      edgesRef.current = nextEdges;
      setNodes(nextNodes);
      setEdges(nextEdges);
      modeRef.current = "neighborhood";
    } catch (err: unknown) {
      if (reqId === expandSeqRef.current) {
        setNeighborhoodError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqId === expandSeqRef.current) setNeighborhoodBusy(false);
    }
  }, []);

  /** Reload the current view in place — used by auto-refresh; pan/zoom
   *  survive. The explored expansion chain is replayed from the overview so
   *  the branch the user drilled into is rebuilt with fresh data. */
  const reloadGraph = useCallback(async () => {
    const sel = selectedRef.current;
    if (modeRef.current !== "neighborhood" || !sel) {
      await loadOverview();
      return;
    }
    await loadOverview();
    const chain: string[] = [];
    let cur: string | null = sel;
    for (let i = 0; cur && i < 8; i += 1) {
      chain.unshift(cur);
      cur = parentOfRef.current.get(cur) ?? null;
    }
    // Fresh slate: the overview reset dropped every branch node, so stale
    // parent mappings must not leak into the replayed membership.
    parentOfRef.current = new Map();
    for (const id of chain) await expandFrom(id, true);
  }, [loadOverview, expandFrom]);

  /** Open a workspace at `path` and run an (incremental) index scan. */
  const openAndScan = useCallback(
    async (path: string) => {
      setScanError(null);
      setWelcome(false);
      const started = performance.now();
      try {
        const req: OpenWorkspace = {
          contract_version: CONTRACT_VERSION,
          path,
        };
        const info = await invoke<WorkspaceInfo>("open_workspace", {
          query: req,
        });
        setWorkspace(info);
        workspaceIdRef.current = info.workspace_id;
        setScanning(true);
        const files = await invoke<string[]>("scan_workspace", {
          workspace_id: info.workspace_id,
        });
        if (!isTauri()) {
          // Mock mode: show the demo graph and fake the event timeline.
          baseIdsRef.current = new Set(MOCK_NODES.map((n) => n.id));
          setNodes(MOCK_NODES);
          setEdges(MOCK_EDGES);
          replayMockEvents(info.workspace_id, files, started);
        } else {
          // Real mode: fill the map with the graph overview right away —
          // an empty canvas after a scan looked like a broken app.
          await loadOverview();
        }
        // A fresh scan reconciled the disk: the index is current again.
        setStaleness(null);
      } catch (err) {
        setScanError(err instanceof Error ? err.message : String(err));
      } finally {
        setScanning(false);
      }
    },
    [replayMockEvents, loadOverview],
  );

  /** Native folder picker (mock mode returns the demo path instantly). */
  const handleOpen = useCallback(async () => {
    try {
      const picked = await invoke<string | null>("pick_folder");
      if (picked) await openAndScan(picked);
    } catch (err) {
      setScanError(err instanceof Error ? err.message : String(err));
    }
  }, [openAndScan]);

  // Boot: real shell restores the last workspace (or shows welcome);
  // mock mode boots straight into the demo graph.
  useEffect(() => {
    let cancelled = false;

    async function boot() {
      if (!isTauri()) {
        const req: OpenWorkspace = {
          contract_version: CONTRACT_VERSION,
          path: WORKSPACE_PATH,
        };
        const info = await invoke<WorkspaceInfo>("open_workspace", {
          query: req,
        });
        if (cancelled) return;
        setWorkspace(info);
        const files = await invoke<string[]>("scan_workspace", {
          workspace_id: info.workspace_id,
        });
        if (cancelled) return;
        baseIdsRef.current = new Set(MOCK_NODES.map((n) => n.id));
        setNodes(MOCK_NODES);
        setEdges(MOCK_EDGES);
        replayMockEvents(info.workspace_id, files, performance.now());
        return;
      }
      const last = await invoke<{ path: string } | null>(
        "get_last_workspace",
      );
      if (cancelled) return;
      if (last?.path) {
        setLastPath(last.path);
        await openAndScan(last.path);
      } else {
        setWelcome(true);
      }
    }

    void boot();
    return () => {
      cancelled = true;
      timers.current.forEach((t) => window.clearTimeout(t));
      timers.current = [];
    };
    // Boot runs once per app lifetime.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Stream real indexing progress from the shell into the bottom panel.
  useEffect(() => {
    if (isTauri()) void listenIndexEvent((ev) => pushEvent(ev as IndexEvent));
  }, [pushEvent]);

  // Staleness probe: once after boot/scan, then every 60 s while the app
  // is open (cheap mtime+size check; hash only for files whose mtime moved).
  const workspaceRoot = workspace?.root ?? null;
  useEffect(() => {
    if (!workspaceRoot) {
      setStaleness(null);
      return;
    }
    void probeStaleness();
    const id = window.setInterval(() => void probeStaleness(), 60_000);
    return () => window.clearInterval(id);
  }, [workspaceRoot, probeStaleness]);

  // Load persisted settings (contract v3). Older backends without the
  // command keep the UI working via the defaults fallback.
  useEffect(() => {
    let cancelled = false;
    invoke<AppSettings>("get_settings")
      .then((s) => {
        if (!cancelled && s && typeof s.ast_index === "boolean") {
          setSettings({
            contract_version: s.contract_version ?? CONTRACT_VERSION,
            ast_index: s.ast_index,
            auto_refresh: typeof s.auto_refresh === "boolean" ? s.auto_refresh : true,
          });
        }
      })
      .catch(() => {
        /* command not implemented yet — defaults stand */
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // Auto-refresh: the shell emits "index://updated" after re-indexing;
  // reload the map in place (no pan/zoom or selection reset). Mock mode
  // has no event bus, so nothing is subscribed there.
  const reloadRef = useRef(reloadGraph);
  reloadRef.current = reloadGraph;
  const autoRefresh = settings.auto_refresh;
  useEffect(() => {
    if (!isTauri() || !autoRefresh) return;
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    const listen = window.__TAURI__?.event?.listen;
    if (!listen) return;
    void listen("index://updated", () => {
      if (cancelled) return;
      // The watcher just re-indexed: the graph is current again.
      setStaleness(null);
      void reloadRef.current();
    })
      .then((u) => {
        if (typeof u === "function") unlisten = u as () => void;
      })
      .catch(() => {
        /* event API unavailable — auto-refresh silently off */
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [autoRefresh]);

  /** Persist a settings change, then refresh the graph; AST toggle rescans. */
  const setSetting = useCallback(
    async (key: "ast_index" | "auto_refresh") => {
      const next: AppSettings = { ...settings, [key]: !settings[key] };
      setSettings(next);
      try {
        await invoke("set_settings", { settings: next });
      } catch {
        /* backend without settings support — local state only */
      }
      if (key === "ast_index" && workspace) {
        // Changing AST indexing invalidates the graph: rescan (the event
        // stream in the bottom panel follows automatically) and reload.
        await openAndScan(workspace.root);
      } else {
        await reloadGraph();
      }
    },
    [settings, workspace, openAndScan, reloadGraph],
  );

  // Files related to the selected symbol: its own file plus the files of
  // every incoming/outgoing edge endpoint (via evidence and endpoint ids).
  // In drill mode (selection made inside an expanded branch) the new files
  // MERGE into the current ones — the path already explored stays open.
  useEffect(() => {
    if (!selectedId) {
      setFocusFileIds([]);
      setFocusChain([]);
      return;
    }
    const drill = drillRef.current;
    let cancelled = false;
    invoke<import("./types/contract").NodeDetail>("get_node_detail", {
      query: {
        contract_version: CONTRACT_VERSION,
        node_id: selectedId,
        limit: 50,
      },
    })
      .then(async (d) => {
        if (cancelled) return;
        const ids = new Set<string>();
        if (d.node.file_id) ids.add(d.node.file_id);
        if (d.file) ids.add(d.file.id);
        const endpoints = new Set<string>();
        for (const e of [...d.incoming, ...d.outgoing]) {
          ids.add(e.source_id);
          ids.add(e.target_id);
          for (const ev of e.evidence) if (ev.file_id) ids.add(ev.file_id);
          if (e.source_id !== selectedId) endpoints.add(e.source_id);
          if (e.target_id !== selectedId) endpoints.add(e.target_id);
        }
        // Resolve the endpoint symbols' own files (caller/callee files),
        // capped so a hub node doesn't fan out into dozens of requests.
        const detailOf = (id: string) =>
          invoke<import("./types/contract").NodeDetail>("get_node_detail", {
            query: {
              contract_version: CONTRACT_VERSION,
              node_id: id,
              limit: 1,
            },
          }).catch(() => null);
        const subs = await Promise.all(
          [...endpoints].slice(0, 12).map((id) => detailOf(id)),
        );
        if (cancelled) return;
        for (const sub of subs) {
          if (!sub) continue;
          if (sub.node.file_id) ids.add(sub.node.file_id);
          if (sub.file) ids.add(sub.file.id);
          // NOTE: do NOT touch parentOf here — expansion owns the layout
          // parents; overwriting them with structural parents collapses the
          // expanded cluster back onto the ring (the "highlight-only" bug).
        }
        // Ancestor chain (file → modules/classes → the symbol itself) so
        // the tree auto-expands down to where the selection lives.
        const chain: string[] = [selectedId];
        let cur = d.node;
        for (let i = 0; i < 6; i += 1) {
          const pid = cur.parent_id;
          if (!pid) break;
          const pd = await detailOf(pid);
          if (!pd || cancelled) break;
          chain.push(pid);
          cur = pd.node;
        }
        setFocusChain((prev) =>
          drill && prev.length > 0 ? [...new Set([...prev, ...chain])] : chain,
        );
        setFocusFileIds((prev) =>
          drill && prev.length > 0 ? [...new Set([...prev, ...ids])] : [...ids],
        );
      })
      .catch(() => {
        if (!cancelled) {
          setFocusFileIds([]);
          setFocusChain([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId]);

  /** Select a node (file or symbol) on the map/tree/search: its relations
   *  expand as a cluster around the node itself — the node does NOT move to
   *  the center. drill=true (click inside an expanded branch) keeps the
   *  explored path; a fresh click replaces the previous branch. */
  const selectNode = useCallback(
    (id: string, drill = false, _kind?: string) => {
      drillRef.current = drill;
      void expandFrom(id, drill);
    },
    [expandFrom],
  );

  // QA/deep-link: ?node=<id> preselects a symbol once the app is mounted
  // (also handy for humans sharing a link to a symbol).
  useEffect(() => {
    const pre =
      typeof window !== "undefined"
        ? new URLSearchParams(window.location.search).get("node")
        : null;
    if (pre) selectNode(pre);
    // Deep link applies once per app lifetime.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const resetGraph = useCallback(() => {
    setSelectedId(null);
    setFocusChain([]);
    setRootId(null);
    setRootIsFile(false);
    setNeighborhoodError(null);
    modeRef.current = "full";
    parentOfRef.current = new Map();
    setParentOf(new Map());
    if (!isTauri()) {
      baseIdsRef.current = new Set(MOCK_NODES.map((n) => n.id));
      setNodes(MOCK_NODES);
      setEdges(MOCK_EDGES);
    } else {
      setNodes([]);
      setEdges([]);
      void loadOverview();
    }
  }, [loadOverview]);

  // Keyboard shortcuts: R resets the graph, H toggles help (when not typing).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && /^(input|textarea|select)$/i.test(target.tagName)) return;
      if (!e.ctrlKey && !e.metaKey && !e.altKey) {
        if (e.key === "r" || e.key === "R" || e.key === "к" || e.key === "К") {
          resetGraph();
        } else if (e.key === "h" || e.key === "H" || e.key === "р" || e.key === "Р") {
          setHelpOpen((v) => !v);
        } else if (e.key === "Escape") {
          setHelpOpen(false);
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [resetGraph]);

  const rootName = nodes.find((x) => x.id === rootId)?.qualified_name ?? null;

  return (
    <div className="app">
      <header className="header">
        <span className="logo">{t("app.name")}</span>
        <button
          className="btn btn-crumb"
          onClick={resetGraph}
          disabled={!workspace || welcome}
          title={t("header.projectTitle")}
          data-testid="nav-overview"
        >
          {workspace ? workspace.name : t("header.noProject")}
        </button>
        <span className="crumbs mono" aria-label="current view">
          <span className="crumb-sep">{t("nav.sep")}</span>
          <span className={`crumb${rootId ? "" : " crumb-active"}`}>
            {t("nav.overview")}
          </span>
          {rootName && (
            <>
              <span className="crumb-sep">{t("nav.sep")}</span>
              <span className="crumb crumb-active" title={rootName}>
                {t(rootIsFile ? "nav.file" : "nav.neighborhood", {
                  name: rootName,
                })}
              </span>
            </>
          )}
        </span>
        <span className="workspace mono">
          {workspace
            ? workspace.root
            : welcome
              ? t("header.noProject")
              : t("header.opening")}
        </span>
        <span className="header-actions">
          {scanning && <span className="hint">{t("header.scanning")}</span>}
          <button
            className="btn"
            onClick={() => void handleOpen()}
            disabled={scanning}
            title={t("header.openTitle")}
            data-testid="open-project"
          >
            {t("header.open")}
          </button>
          {workspace && (
            <button
              className="btn"
              onClick={() => void openAndScan(workspace.root)}
              disabled={scanning}
              title={t("header.rescanTitle")}
            >
              {t("header.rescan")}
            </button>
          )}
          <button
            className="btn"
            onClick={() => {
              setTalkTab("threads");
              setTalkOpen(true);
            }}
            title={t("talk.btnTitle")}
            data-testid="talk-open"
          >
            {t("talk.btn")}
            {talkUnread + requests.pendingCount > 0 && (
              <span
                className="talk-badge"
                title={t("presence.requestsBadgeTitle")}
                data-testid="talk-badge"
              >
                {talkUnread + requests.pendingCount}
              </span>
            )}
          </button>
          <button
            className="btn"
            onClick={() => {
              setTalkTab("online");
              setTalkOpen(true);
            }}
            title={t("presence.btnTitle")}
            data-testid="presence-open"
          >
            <span
              className={`presence-dot ${presence.onlineCount > 0 ? "on" : "off"}`}
              aria-hidden="true"
            />
            {t("presence.btn", { n: presence.onlineCount })}
          </button>
          <button
            className="btn"
            onClick={() => setShareOpen(true)}
            title={t("share.btnTitle")}
            data-testid="share-open"
          >
            <span
              className={`share-dot ${share.info ? (share.info.mode === "ngrok" ? "ngrok" : "lan") : "off"}`}
              aria-hidden="true"
            />
            {t("share.btn")}
          </button>
          <button
            className="btn"
            onClick={() => {
              setShareTab("sync");
              setShareOpen(true);
            }}
            title={
              sync.status?.last_run_at
                ? t("sync.indicatorTitleRun", { time: sync.status.last_run_at })
                : t("sync.indicatorTitle")
            }
            data-testid="sync-indicator"
          >
            <span
              className={`sync-dot ${
                sync.status
                  ? sync.status.last_error
                    ? "err"
                    : sync.status.enabled
                      ? "ok"
                      : "off"
                  : "off"
              }`}
              aria-hidden="true"
            />
            {t("sync.btn")}
            {(sync.status?.conflicts_open ?? 0) > 0 && (
              <span className="talk-badge" data-testid="sync-indicator-badge">
                {sync.status?.conflicts_open}
              </span>
            )}
          </button>
          <button
            className="btn"
            onClick={() => setHelpOpen((v) => !v)}
            title={t("header.helpTitle")}
            aria-pressed={helpOpen}
            data-testid="help"
          >
            {t("header.help")}
          </button>
          <button
            className="btn toggle"
            onClick={() => void setSetting("ast_index")}
            aria-pressed={settings.ast_index}
            title={t("header.astTitle")}
            data-testid="toggle-ast"
          >
            <span className="toggle-dot" aria-hidden="true" />
            {t("header.astToggle")}
          </button>
          <button
            className="btn toggle"
            onClick={() => void setSetting("auto_refresh")}
            aria-pressed={settings.auto_refresh}
            title={t("header.autoRefreshTitle")}
            data-testid="toggle-autorefresh"
          >
            <span className="toggle-dot" aria-hidden="true" />
            {t("header.autoRefresh")}
          </button>
          <button
            className="btn btn-lang"
            onClick={toggle}
            title={t("header.langTitle")}
            data-testid="lang-toggle"
          >
            {t("header.lang")}
          </button>
        </span>
        <span className="contract mono">{t("header.contract", { v: CONTRACT_VERSION })}</span>
      </header>
      <div className="layout">
        <LeftPanel
          workspaceId={workspace?.workspace_id ?? null}
          onSelect={(node: NodeDto, drill?: boolean) =>
            selectNode(node.id, !!drill, node.kind)
          }
          focusChain={focusChain}
          initialTab={
            typeof window !== "undefined" &&
            new URLSearchParams(window.location.search).get("tab") === "files"
              ? "files"
              : "search"
          }
          focusNodeId={selectedId}
          focusFileIds={focusFileIds}
        />
        {welcome ? (
          <div className="panel welcome" aria-label="Welcome">
            <div className="welcome-card">
              <h1>{t("welcome.title")}</h1>
              <p>{t("welcome.desc")}</p>
              <ol className="welcome-steps">
                <li>{t("welcome.step1")}</li>
                <li>{t("welcome.step2")}</li>
                <li>{t("welcome.step3")}</li>
                <li>{t("welcome.step4")}</li>
              </ol>
              <button
                className="btn btn-primary"
                onClick={() => void handleOpen()}
                disabled={scanning}
                data-testid="welcome-open"
              >
                {t("welcome.open")}
              </button>
              {lastPath && (
                <button
                  className="btn"
                  onClick={() => void openAndScan(lastPath)}
                  disabled={scanning}
                >
                  {t("welcome.reopen", { path: lastPath })}
                </button>
              )}
              <p className="hint">{t("welcome.hint")}</p>
            </div>
          </div>
        ) : (
          <CenterMap
            nodes={nodes}
            edges={edges}
            selectedId={selectedId}
            rootId={rootId}
            parentOf={parentOf}
            loading={neighborhoodBusy}
            claimsByPath={presence.claimsByPath}
            shareInfo={share.info}
            onSelect={(id: string, kind?: string) =>
              // A node that arrived with an expansion lives INSIDE the
              // branch: clicking it drills deeper (the explored path stays).
              // A base/overview node is a fresh pick: it replaces the branch.
              selectNode(id, parentOfRef.current.has(id), kind)
            }
            onReset={resetGraph}
          />
        )}
        <RightPanel
          selectedId={selectedId}
          nodes={nodes}
          onSelect={(id: string) => selectNode(id)}
        />
        <BottomPanel events={events} />
      </div>
      {scanError && (
        <div className="error app-error">{t("err.workspace", { msg: scanError })}</div>
      )}
      {staleness && staleness.changed + staleness.removed + staleness.new_files > 0 && !scanning && (
        <div className="stale-banner" role="status" data-testid="stale-banner">
          <span>
            {t("stale.msg", {
              changed: staleness.changed,
              removed: staleness.removed,
              added: staleness.new_files,
            })}
          </span>
          <button
            className="btn"
            onClick={() => workspace && void openAndScan(workspace.root)}
            data-testid="stale-reindex"
          >
            {t("stale.reindex")}
          </button>
          <button
            className="btn"
            onClick={() => setStaleness(null)}
            aria-label={t("stale.dismiss")}
          >
            ✕
          </button>
        </div>
      )}
      {neighborhoodError && (
        <div className="error app-error">{t("err.neighborhood", { msg: neighborhoodError })}</div>
      )}
      <AgentTalk
        open={talkOpen}
        onClose={() => setTalkOpen(false)}
        workspaceId={workspace?.workspace_id ?? null}
        initialThreadId={
          typeof window !== "undefined"
            ? new URLSearchParams(window.location.search).get("thread")
            : null
        }
        anchorNodeId={selectedId}
        anchorNodeName={
          selectedId ? nodes.find((n) => n.id === selectedId)?.qualified_name ?? null : null
        }
        presence={presence}
        activity={activity}
        requests={requests}
        tab={talkTab}
        onTab={setTalkTab}
      />
      <SharePanel
        open={shareOpen}
        onClose={() => setShareOpen(false)}
        tab={shareTab}
        onTab={setShareTab}
        syncConflictsBadge={sync.status?.conflicts_open ?? 0}
        info={share.info}
        onRefresh={share.refresh}
        workspaceRoot={workspace?.root ?? null}
      />
      {helpOpen && (
        <div
          className="help-overlay"
          role="dialog"
          aria-modal="true"
          aria-label={t("help.title")}
          onClick={() => setHelpOpen(false)}
          data-testid="help-overlay"
        >
          <div className="help-card" onClick={(e) => e.stopPropagation()}>
            <h2>{t("help.title")}</h2>
            <div className="help-step">
              <div className="help-step-title">{t("help.s1t")}</div>
              <p>{t("help.s1d")}</p>
            </div>
            <div className="help-step">
              <div className="help-step-title">{t("help.s2t")}</div>
              <p>{t("help.s2d")}</p>
            </div>
            <div className="help-step">
              <div className="help-step-title">{t("help.s3t")}</div>
              <p>{t("help.s3d")}</p>
            </div>
            <div className="help-step">
              <div className="help-step-title">{t("help.s4t")}</div>
              <p>{t("help.s4d")}</p>
            </div>
            <p className="hint">{t("help.keys")}</p>
            <button className="btn btn-primary" onClick={() => setHelpOpen(false)} autoFocus>
              {t("help.close")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
