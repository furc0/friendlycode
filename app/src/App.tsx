import { useCallback, useEffect, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type FileGraphResult,
  type IndexEvent,
  type Neighborhood,
  type NeighborhoodQuery,
  type NodeDto,
  type OpenWorkspace,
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
import { useI18n } from "./lib/i18n";
import { LeftPanel } from "./components/LeftPanel";
import { CenterMap } from "./components/CenterMap";
import { RightPanel } from "./components/RightPanel";
import { BottomPanel, type TimedEvent } from "./components/BottomPanel";

const WORKSPACE_PATH = "C:/mock/game";

export default function App() {
  const { t, toggle } = useI18n();
  const [workspace, setWorkspace] = useState<WorkspaceInfo | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  // Real shell with no workspace opened yet -> show the welcome screen.
  const [welcome, setWelcome] = useState(false);
  const [lastPath, setLastPath] = useState<string | null>(null);
  // "full" = whole mock graph until the first selection; "neighborhood" =
  // accumulated neighborhoods of everything selected since the last reset;
  // "file" = the file-subgraph view (file center, its symbols + their edges).
  const modeRef = useRef<"full" | "neighborhood" | "file">("full");
  const nbReqRef = useRef(0);
  const [nodes, setNodes] = useState<NodeDto[]>([]);
  const [edges, setEdges] = useState<EdgeDto[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [rootId, setRootId] = useState<string | null>(null);
  // True while the map root is a file (drives the breadcrumb label).
  const [rootIsFile, setRootIsFile] = useState(false);
  const [neighborhoodBusy, setNeighborhoodBusy] = useState(false);
  const [neighborhoodError, setNeighborhoodError] = useState<string | null>(null);
  const [events, setEvents] = useState<TimedEvent[]>([]);
  const [helpOpen, setHelpOpen] = useState(false);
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

  const pushEvent = useCallback((event: IndexEvent) => {
    setEvents((prev) => [...prev, { event, at: Date.now() }]);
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

  /** Load the workspace graph overview into the map (real shell mode). */
  const loadOverview = useCallback(async () => {
    try {
      const ov = await invoke<Overview>("get_graph_overview", { limit: 80 });
      modeRef.current = "full";
      setNodes(ov.nodes);
      setEdges(ov.edges);
    } catch {
      // Overview is a convenience view: on failure the map simply stays
      // empty until the user selects a node (neighborhood still works).
    }
  }, []);

  /** Reload the current view (overview, selected neighborhood or file
   *  graph) in place — used by auto-refresh; pan/zoom and other state survive. */
  const reloadGraph = useCallback(async () => {
    const sel = selectedRef.current;
    if (modeRef.current === "file" && sel) {
      try {
        const fg = await invoke<FileGraphResult>("get_file_graph", {
          query: { contract_version: CONTRACT_VERSION, file_id: sel, limit: 150 },
        });
        setNodes(fg.nodes);
        setEdges(fg.edges);
      } catch {
        /* keep the stale view if the refresh failed */
      }
    } else if (modeRef.current === "neighborhood" && sel) {
      const req: NeighborhoodQuery = {
        contract_version: CONTRACT_VERSION,
        node_id: sel,
        depth: 2,
        edge_types: [],
        limit: 100,
      };
      try {
        const nb = await invoke<Neighborhood>("get_neighborhood", { query: req });
        setNodes((prev) => {
          const byId = new Map(prev.map((n) => [n.id, n]));
          for (const n of nb.nodes) byId.set(n.id, n);
          return [...byId.values()];
        });
        setEdges((prev) => {
          const byId = new Map(prev.map((e) => [e.id, e]));
          for (const e of nb.edges) byId.set(e.id, e);
          return [...byId.values()];
        });
      } catch {
        /* keep the stale view if the refresh failed */
      }
    } else {
      await loadOverview();
    }
  }, [loadOverview]);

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
        setScanning(true);
        const files = await invoke<string[]>("scan_workspace", {
          workspace_id: info.workspace_id,
        });
        if (!isTauri()) {
          // Mock mode: show the demo graph and fake the event timeline.
          setNodes(MOCK_NODES);
          setEdges(MOCK_EDGES);
          replayMockEvents(info.workspace_id, files, started);
        } else {
          // Real mode: fill the map with the graph overview right away —
          // an empty canvas after a scan looked like a broken app.
          await loadOverview();
        }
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
      if (!cancelled) void reloadRef.current();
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

  /** Show a FILE on the map: its symbols at the center with every edge of
   *  every symbol (incoming/outgoing) and the external endpoints. This is
   *  the "click a file → its relations light up" view. */
  const selectFile = useCallback((fileId: string) => {
    drillRef.current = false;
    setSelectedId(fileId);
    setNeighborhoodBusy(true);
    setNeighborhoodError(null);
    modeRef.current = "file";
    setRootIsFile(true);
    const reqId = ++nbReqRef.current;
    void invoke<FileGraphResult>("get_file_graph", {
      query: {
        contract_version: CONTRACT_VERSION,
        file_id: fileId,
        limit: 150,
      },
    })
      .then((fg) => {
        if (reqId !== nbReqRef.current) return;
        setNodes(fg.nodes);
        setEdges(fg.edges);
        setRootId(fileId);
      })
      .catch((err: unknown) => {
        if (reqId !== nbReqRef.current) return;
        setNeighborhoodError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (reqId === nbReqRef.current) setNeighborhoodBusy(false);
      });
  }, []);

  /** Select a symbol. drill=true (click inside an expanded tree branch)
   *  keeps previously expanded branches; otherwise the tree resets to the
   *  new selection's branches. File nodes switch to the file-graph view. */
  const selectNode = useCallback((id: string, drill = false, kind?: string) => {
    if (kind === "file") {
      selectFile(id);
      return;
    }
    drillRef.current = drill;
    setSelectedId(id);
    setNeighborhoodBusy(true);
    setNeighborhoodError(null);
    setRootIsFile(false);
    const wasFull = modeRef.current !== "neighborhood";
    modeRef.current = "neighborhood";
    // Guard against out-of-order responses: only the latest request may
    // update the graph (fast selection changes used to race here).
    const reqId = ++nbReqRef.current;
    const req: NeighborhoodQuery = {
      contract_version: CONTRACT_VERSION,
      node_id: id,
      depth: 2,
      edge_types: [],
      limit: 100,
    };
    void invoke<Neighborhood>("get_neighborhood", { query: req })
      .then((nb) => {
        if (reqId !== nbReqRef.current) return;
        // First selection switches the map from the full graph to the
        // neighborhood view; later selections accumulate on top of it.
        setNodes((prev) => {
          const base = wasFull ? [] : prev;
          const byId = new Map(base.map((n) => [n.id, n]));
          for (const n of nb.nodes) byId.set(n.id, n);
          return [...byId.values()];
        });
        setEdges((prev) => {
          const base = wasFull ? [] : prev;
          const byId = new Map(base.map((e) => [e.id, e]));
          for (const e of nb.edges) byId.set(e.id, e);
          return [...byId.values()];
        });
        setRootId(nb.root_id);
      })
      .catch((err: unknown) => {
        if (reqId !== nbReqRef.current) return;
        setNeighborhoodError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (reqId === nbReqRef.current) setNeighborhoodBusy(false);
      });
  }, [selectFile]);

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
    if (!isTauri()) {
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
            loading={neighborhoodBusy}
            onSelect={(id: string, kind?: string) => selectNode(id, false, kind)}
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
      {neighborhoodError && (
        <div className="error app-error">{t("err.neighborhood", { msg: neighborhoodError })}</div>
      )}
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
