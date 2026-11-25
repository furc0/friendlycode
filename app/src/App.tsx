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
import { invoke, MOCK_EDGES, MOCK_NODES } from "./lib/tauri";
import { LeftPanel } from "./components/LeftPanel";
import { CenterMap } from "./components/CenterMap";
import { RightPanel } from "./components/RightPanel";
import { BottomPanel, type TimedEvent } from "./components/BottomPanel";

const WORKSPACE_PATH = "C:/mock/game";

export default function App() {
  const [workspace, setWorkspace] = useState<WorkspaceInfo | null>(null);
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
  const timers = useRef<number[]>([]);

  const pushEvent = useCallback((event: IndexEvent) => {
    setEvents((prev) => [...prev, { event, at: Date.now() }]);
  }, []);

  useEffect(() => {
    let cancelled = false;
    const started = performance.now();

    async function boot() {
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

      // Start screen: show the whole mock graph until the first selection —
      // an empty canvas gives no clue what to search for.
      setNodes(MOCK_NODES);
      setEdges(MOCK_EDGES);

      // Replay an indexing timeline into the bottom panel.
      pushEvent({
        type: "scan_started",
        workspace_id: info.workspace_id,
        total_files: files.length,
      });
      files.forEach((path, i) => {
        const t = window.setTimeout(() => {
          if (!cancelled)
            pushEvent({
              type: "file_indexed",
              workspace_id: info.workspace_id,
              path,
              done: i + 1,
              total: files.length,
            });
        }, 250 * (i + 1));
        timers.current.push(t);
      });
      const t = window.setTimeout(() => {
        if (!cancelled)
          pushEvent({
            type: "index_finished",
            workspace_id: info.workspace_id,
            run_id: "run-mock-1",
            indexed: files.length,
            failed: 0,
            duration_ms: Math.round(performance.now() - started),
          });
      }, 250 * (files.length + 1));
      timers.current.push(t);
    }

    void boot();
    return () => {
      cancelled = true;
      timers.current.forEach((t) => window.clearTimeout(t));
      timers.current = [];
    };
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
    setNodes(MOCK_NODES);
    setEdges(MOCK_EDGES);
  }, []);

  // Keyboard shortcut: R resets the graph (when not typing in an input).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && /^(input|textarea|select)$/i.test(target.tagName)) return;
      if (
        (e.key === "r" || e.key === "R" || e.key === "к" || e.key === "К") &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey
      ) {
        resetGraph();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [resetGraph]);

  return (
    <div className="app">
      <header className="header">
        <span className="logo">FriendlyCode</span>
        <span className="workspace mono">
          {workspace ? `${workspace.name} — ${workspace.root}` : "opening workspace…"}
        </span>
        <span className="contract mono">contract v{CONTRACT_VERSION}</span>
      </header>
      <div className="layout">
        <LeftPanel
          workspaceId={workspace?.workspace_id ?? null}
          onSelect={(node: NodeDto) => selectNode(node.id)}
        />
        <CenterMap
          nodes={nodes}
          edges={edges}
          selectedId={selectedId}
          rootId={rootId}
          loading={neighborhoodBusy}
          onSelect={selectNode}
          onReset={resetGraph}
        />
        <RightPanel
          selectedId={selectedId}
          nodes={nodes}
          onSelect={selectNode}
        />
        <BottomPanel events={events} />
      </div>
      {neighborhoodError && (
        <div className="error app-error">get_neighborhood failed: {neighborhoodError}</div>
      )}
    </div>
  );
}
