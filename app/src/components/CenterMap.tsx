import { useMemo } from "react";
import type { EdgeDto, NodeDto, NodeKind } from "../types/contract";
// (NodeDto used for props; EdgeDto for edges)

interface Props {
  nodes: NodeDto[];
  edges: EdgeDto[];
  selectedId: string | null;
  onSelect: (id: string) => void;
}

const W = 900;
const H = 640;
const CX = W / 2;
const CY = H / 2;
const RADIUS = Math.min(W, H) / 2 - 90;

const KIND_COLORS: Partial<Record<NodeKind, string>> = {
  file: "#8b949e",
  class: "#58a6ff",
  method: "#d2a8ff",
  function: "#d2a8ff",
  test: "#3fb950",
  interface: "#f0883e",
  trait: "#f0883e",
  enum: "#f0883e",
};

const DEFAULT_COLOR = "#58a6ff";

export function CenterMap({ nodes, edges, selectedId, onSelect }: Props) {
  // Nodes on a circle, stable order by id so the layout doesn't jump.
  const positions = useMemo(() => {
    const sorted = [...nodes].sort((a, b) => a.id.localeCompare(b.id));
    const map = new Map<string, { x: number; y: number }>();
    const n = Math.max(sorted.length, 1);
    sorted.forEach((node, i) => {
      const angle = (2 * Math.PI * i) / n - Math.PI / 2;
      map.set(node.id, {
        x: CX + RADIUS * Math.cos(angle),
        y: CY + RADIUS * Math.sin(angle),
      });
    });
    return { map, ordered: sorted };
  }, [nodes]);

  return (
    <div className="panel center-map" aria-label="Graph map">
      <svg
        viewBox={`0 0 ${W} ${H}`}
        width="100%"
        height="100%"
        role="img"
        aria-label="Symbol graph"
      >
        <defs>
          <marker
            id="arrow"
            viewBox="0 0 10 10"
            refX="9"
            refY="5"
            markerWidth="7"
            markerHeight="7"
            orient="auto-start-reverse"
          >
            <path d="M 0 0 L 10 5 L 0 10 z" fill="#4d5866" />
          </marker>
        </defs>

        {edges.map((edge) => {
          const a = positions.map.get(edge.source_id);
          const b = positions.map.get(edge.target_id);
          if (!a || !b) return null;
          const touches =
            edge.source_id === selectedId || edge.target_id === selectedId;
          // Shorten the line so the arrowhead lands at the circle border.
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const len = Math.hypot(dx, dy) || 1;
          const r = 16;
          const x2 = b.x - (dx / len) * r;
          const y2 = b.y - (dy / len) * r;
          return (
            <g key={edge.id}>
              <line
                x1={a.x}
                y1={a.y}
                x2={x2}
                y2={y2}
                stroke={touches ? "#58a6ff" : "#33404f"}
                strokeWidth={touches ? 2 : 1.2}
                strokeDasharray={edge.edge_type === "TESTS" ? "5 4" : undefined}
                markerEnd="url(#arrow)"
              />
              <text
                x={(a.x + b.x) / 2}
                y={(a.y + b.y) / 2 - 5}
                className="edge-label"
                textAnchor="middle"
              >
                {edge.edge_type}
              </text>
            </g>
          );
        })}

        {positions.ordered.map((node) => {
          const p = positions.map.get(node.id);
          if (!p) return null;
          const selected = node.id === selectedId;
          const color = KIND_COLORS[node.kind] ?? DEFAULT_COLOR;
          return (
            <g
              key={node.id}
              className="node"
              onClick={() => onSelect(node.id)}
              role="button"
              aria-label={node.qualified_name}
            >
              {selected && (
                <circle cx={p.x} cy={p.y} r={20} fill="none" stroke="#58a6ff" strokeWidth={2} />
              )}
              <circle
                cx={p.x}
                cy={p.y}
                r={13}
                fill={color}
                fillOpacity={selected ? 1 : 0.75}
                stroke="#0e1116"
                strokeWidth={2}
              />
              <text x={p.x} y={p.y + 30} textAnchor="middle" className="node-label">
                {node.name}
              </text>
            </g>
          );
        })}
      </svg>
      {nodes.length === 0 && <div className="hint map-hint">no graph yet</div>}
    </div>
  );
}
