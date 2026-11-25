import { useCallback, useEffect, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type IndexEvent,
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
  const [nodes, setNodes] = useState<NodeDto[]>([]);
  const [edges, setEdges] = useState<EdgeDto[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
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

      // Seed the map from the mock graph (real shell will answer
      // get_neighborhood per selection instead).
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

  const selectNode = useCallback(
    (id: string) => {
      setSelectedId(id);
      // Ask the backend for the neighborhood (mock answers locally).
      const req: NeighborhoodQuery = {
        contract_version: CONTRACT_VERSION,
        node_id: id,
        depth: 2,
        edge_types: [],
        limit: 100,
      };
      void invoke<unknown>("get_neighborhood", { query: req }).catch(() => {
        /* selection highlight works regardless */
      });
    },
    [],
  );

  const selected = nodes.find((n) => n.id === selectedId) ?? null;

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
          onSelect={(node: NodeDto) => selectNode(node.id)}
        />
        <CenterMap
          nodes={nodes}
          edges={edges}
          selectedId={selectedId}
          onSelect={selectNode}
        />
        <RightPanel
          node={selected}
          nodes={nodes}
          edges={edges}
          onSelect={selectNode}
        />
        <BottomPanel events={events} />
      </div>
    </div>
  );
}
