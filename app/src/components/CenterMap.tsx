import { useMemo } from "react";
import type { EdgeDto, EdgeType, NodeDto, NodeKind } from "../types/contract";
import { useI18n, type TKey } from "../lib/i18n";

interface Props {
  nodes: NodeDto[];
  edges: EdgeDto[];
  selectedId: string | null;
  /** Root of the current neighborhood (drawn at the center, ring = its neighbors). */
  rootId: string | null;
  /** True while the neighborhood request for the selection is in flight. */
  loading?: boolean;
  onSelect: (id: string) => void;
  onReset: () => void;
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

/** Edge colors by type (minimum: CALLS, TESTS, DEFINES). */
const EDGE_COLORS: Partial<Record<EdgeType, string>> = {
  CALLS: "#58a6ff",
  TESTS: "#3fb950",
  DEFINES: "#6e7681",
};
/** Localized short label for an edge type (falls back to "other"). */
const EDGE_LABEL_KEY: Partial<Record<EdgeType, TKey>> = {
  CALLS: "legend.CALLS",
  TESTS: "legend.TESTS",
  DEFINES: "legend.DEFINES",
};
const DEFAULT_EDGE_COLOR = "#f0883e";

const LEGEND_KEYS: { key: TKey; color: string; dashed?: boolean }[] = [
  { key: "legend.CALLS", color: EDGE_COLORS.CALLS! },
  { key: "legend.TESTS", color: EDGE_COLORS.TESTS!, dashed: true },
  { key: "legend.DEFINES", color: EDGE_COLORS.DEFINES! },
  { key: "legend.other", color: DEFAULT_EDGE_COLOR },
];

export function CenterMap({
  nodes,
  edges,
  selectedId,
  rootId,
  loading,
  onSelect,
  onReset,
}: Props) {
  const { t } = useI18n();
  // Root of the neighborhood sits at the center; everything else stays on a
  // stable ring sorted by id so the layout doesn't jump between selections.
  const positions = useMemo(() => {
    const map = new Map<string, { x: number; y: number }>();
    const ring = nodes
      .filter((n) => n.id !== rootId)
      .sort((a, b) => a.id.localeCompare(b.id));
    const n = Math.max(ring.length, 1);
    ring.forEach((node, i) => {
      const angle = (2 * Math.PI * i) / n - Math.PI / 2;
      map.set(node.id, {
        x: CX + RADIUS * Math.cos(angle),
        y: CY + RADIUS * Math.sin(angle),
      });
    });
    if (rootId && nodes.some((x) => x.id === rootId)) {
      map.set(rootId, { x: CX, y: CY });
    }
    return { map, ordered: nodes };
  }, [nodes, rootId]);

  return (
    <div className="panel center-map" aria-label="Graph map">
      <div className="map-toolbar">
        <button
          className={`btn${rootId ? " btn-primary" : ""}`}
          onClick={onReset}
          title={t("map.homeTitle")}
          disabled={nodes.length === 0 && !rootId}
          data-testid="map-home"
        >
          ⌂ {t("map.home")}
        </button>
        {rootId ? (
          <span className="map-root mono">
            {t("map.neighborhoodOf")}{" "}
            {nodes.find((x) => x.id === rootId)?.qualified_name ?? rootId}
          </span>
        ) : (
          nodes.length > 0 && (
            <span className="map-root mono">
              {t("map.overview")}
            </span>
          )
        )}
        {loading && <span className="hint">{t("map.loading")}</span>}
      </div>
      <svg
        viewBox={`0 0 ${W} ${H}`}
        width="100%"
        height="100%"
        role="img"
        aria-label={t("map.aria")}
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
          const color = EDGE_COLORS[edge.edge_type] ?? DEFAULT_EDGE_COLOR;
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
                stroke={color}
                strokeOpacity={touches ? 1 : 0.55}
                strokeWidth={touches ? 2.2 : 1.2}
                strokeDasharray={edge.edge_type === "TESTS" ? "5 4" : undefined}
                markerEnd="url(#arrow)"
              />
              <text
                x={(a.x + b.x) / 2}
                y={(a.y + b.y) / 2 - 5}
                className="edge-label"
                textAnchor="middle"
              >
                {t(EDGE_LABEL_KEY[edge.edge_type] ?? "legend.other")}
              </text>
            </g>
          );
        })}

        {positions.ordered.map((node) => {
          const p = positions.map.get(node.id);
          if (!p) return null;
          const selected = node.id === selectedId;
          const isRoot = node.id === rootId;
          const color = KIND_COLORS[node.kind] ?? DEFAULT_COLOR;
          const r = isRoot ? 17 : 13;
          return (
            <g
              key={node.id}
              className="node"
              onClick={() => onSelect(node.id)}
              role="button"
              aria-label={node.qualified_name}
            >
              {(selected || isRoot) && (
                <circle
                  cx={p.x}
                  cy={p.y}
                  r={r + 7}
                  fill="none"
                  stroke={isRoot ? "#f0883e" : "#58a6ff"}
                  strokeWidth={2}
                  strokeDasharray={isRoot && !selected ? "3 3" : undefined}
                />
              )}
              <circle
                cx={p.x}
                cy={p.y}
                r={r}
                fill={color}
                fillOpacity={selected || isRoot ? 1 : 0.75}
                stroke="#0e1116"
                strokeWidth={2}
              />
              <text x={p.x} y={p.y + r + 17} textAnchor="middle" className="node-label">
                {node.name}
              </text>
            </g>
          );
        })}

        {/* Legend */}
        <g transform={`translate(14 ${H - 16 - LEGEND_KEYS.length * 18})`} aria-label={t("map.legend")}>
          <rect
            x={-6}
            y={-14}
            width={130}
            height={LEGEND_KEYS.length * 18 + 10}
            rx={6}
            fill="#161b22"
            fillOpacity={0.85}
            stroke="#21262d"
          />
          {LEGEND_KEYS.map((l, i) => (
            <g key={l.key} transform={`translate(0 ${i * 18})`}>
              <line
                x1={0}
                y1={-4}
                x2={26}
                y2={-4}
                stroke={l.color}
                strokeWidth={2}
                strokeDasharray={l.dashed ? "5 4" : undefined}
              />
              <text x={32} y={0} className="edge-label" fontSize={10}>
                {t(l.key)}
              </text>
            </g>
          ))}
        </g>
      </svg>
      {nodes.length === 0 && (
        <div className="hint map-hint">{t("map.empty")}</div>
      )}
    </div>
  );
}
