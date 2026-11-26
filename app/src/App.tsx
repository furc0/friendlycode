import { useCallback, useEffect, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type IndexEvent,
  type Neighborhood,
  type NeighborhoodQuery,
  type NodeDto,
  type OpenWorkspace,
  type WorkspaceInfo,
} from "./types/contract";

type Overview = { nodes: NodeDto[]; edges: EdgeDto[]; truncated: boolean };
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
  // accumulated neighborhoods of everything selected since the last reset.
  const modeRef = useRef<"full" | "neighborhood">("full");
  const nbReqRef = useRef(0);
  const [nodes, setNodes] = useState<NodeDto[]>([]);
  const [edges, setEdges] = useState<EdgeDto[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [rootId, setRootId] = useState<string | null>(null);
  const [neighborhoodBusy, setNeighborhoodBusy] = useState(false);
  const [neighborhoodError, setNeighborhoodError] = useState<string | null>(null);
  const [events, setEvents] = useState<TimedEvent[]>([]);
  const [helpOpen, setHelpOpen] = useState(false);
  const timers = useRef<number[]>([]);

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

  const selectNode = useCallback((id: string) => {
    setSelectedId(id);
    setNeighborhoodBusy(true);
    setNeighborhoodError(null);
    const wasFull = modeRef.current === "full";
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
  }, []);

  const resetGraph = useCallback(() => {
    setSelectedId(null);
    setRootId(null);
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
                {t("nav.neighborhood", { name: rootName })}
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
          onSelect={(node: NodeDto) => selectNode(node.id)}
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
            onSelect={selectNode}
            onReset={resetGraph}
          />
        )}
        <RightPanel
          selectedId={selectedId}
          nodes={nodes}
          onSelect={selectNode}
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
