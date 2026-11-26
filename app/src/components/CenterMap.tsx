import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { EdgeDto, EdgeType, NodeDto, NodeKind } from "../types/contract";
import { useI18n, type TKey } from "../lib/i18n";

interface Props {
  nodes: NodeDto[];
  edges: EdgeDto[];
  selectedId: string | null;
  /** Focus of the current view (its relations are expanded around it). */
  rootId: string | null;
  /** child id -> parent id for nodes revealed by an expansion: they are
   *  laid out as a cluster AROUND the parent, never at the map center. */
  parentOf?: Map<string, string>;
  /** True while the neighborhood request for the selection is in flight. */
  loading?: boolean;
  onSelect: (id: string, kind?: string) => void;
  onReset: () => void;
}

const W = 900;
const H = 640;
const CX = W / 2;
const CY = H / 2;
const RADIUS = Math.min(W, H) / 2 - 90;

/** Zoom bounds of the viewport transform. */
const K_MIN = 0.2;
const K_MAX = 4;
const K_STEP = 1.25;
/** Layout-radius (node spacing) bounds, multiplied into ring distances. */
const R_MIN = 0.5;
const R_MAX = 6;
/** Label font size is counter-scaled but clamped to this readable range. */
const FONT_MIN = 10;
const FONT_MAX = 14;
/** Labels longer than this get ellipsized (full name stays in `title`). */
const LABEL_MAX = 24;

/** Viewport transform: the <g> is drawn as translate(x,y) scale(k). */
interface View {
  x: number;
  y: number;
  k: number;
}
const IDLE_VIEW: View = { x: 0, y: 0, k: 1 };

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

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

function truncate(s: string): string {
  return s.length > LABEL_MAX ? `${s.slice(0, LABEL_MAX - 1)}…` : s;
}

/**
 * SVG graph with pan/zoom: all nodes live inside one transformed <g>, so
 * panning/zooming never mutates node coordinates. The layout radius slider
 * scales node distances (positions are derived, not stored).
 */
export function CenterMap({
  nodes,
  edges,
  selectedId,
  rootId,
  parentOf,
  loading,
  onSelect,
  onReset,
}: Props) {
  const { t } = useI18n();
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [view, setView] = useState<View>(IDLE_VIEW);
  const [radiusK, setRadiusK] = useState(1);
  const [panning, setPanning] = useState(false);
  const panRef = useRef<{
    sx: number;
    sy: number;
    vx: number;
    vy: number;
    moved: boolean;
  } | null>(null);
  // Survives pointerup so the trailing click event can be swallowed when
  // the pointer gesture was a pan, not a node click.
  const panMovedRef = useRef(false);

  /** Convert client (screen) coordinates into viewBox units. */
  const toViewBox = useCallback((clientX: number, clientY: number) => {
    const rect = svgRef.current?.getBoundingClientRect();
    if (!rect || rect.width === 0 || rect.height === 0) {
      return { x: CX, y: CY };
    }
    return {
      x: ((clientX - rect.left) / rect.width) * W,
      y: ((clientY - rect.top) / rect.height) * H,
    };
  }, []);

  /** Zoom by a factor around a viewBox-space point (default: canvas center). */
  const zoomBy = useCallback((factor: number, px?: number, py?: number) => {
    setView((v) => {
      const k = clamp(v.k * factor, K_MIN, K_MAX);
      const cx = px ?? CX;
      const cy = py ?? CY;
      const ratio = k / v.k;
      return {
        k,
        x: cx - (cx - v.x) * ratio,
        y: cy - (cy - v.y) * ratio,
      };
    });
  }, []);

  // Wheel zoom needs a non-passive listener to preventDefault (React's
  // onWheel is passive on document level in some setups).
  useEffect(() => {
    const svg = svgRef.current;
    if (!svg) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const p = toViewBox(e.clientX, e.clientY);
      zoomBy(e.deltaY < 0 ? K_STEP : 1 / K_STEP, p.x, p.y);
    };
    svg.addEventListener("wheel", onWheel, { passive: false });
    return () => svg.removeEventListener("wheel", onWheel);
  }, [toViewBox, zoomBy]);

  const onPointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    if (e.button !== 0) return;
    const p = toViewBox(e.clientX, e.clientY);
    panRef.current = { sx: p.x, sy: p.y, vx: view.x, vy: view.y, moved: false };
    panMovedRef.current = false;
    setPanning(true);
    svgRef.current?.setPointerCapture(e.pointerId);
  };

  const onPointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const st = panRef.current;
    const svg = svgRef.current;
    if (!st || !svg) return;
    const p = toViewBox(e.clientX, e.clientY);
    const dx = p.x - st.sx;
    const dy = p.y - st.sy;
    // (moved flag updated below)
    if (Math.abs(dx) + Math.abs(dy) > 2) {
      st.moved = true;
      panMovedRef.current = true;
    }
    // Screen-space delta -> viewBox units (svg is stretched to its box).
    const rect = svg.getBoundingClientRect();
    const scaleX = rect.width > 0 ? W / rect.width : 1;
    const scaleY = rect.height > 0 ? H / rect.height : 1;
    setView((v) => ({ ...v, x: st.vx + dx * scaleX, y: st.vy + dy * scaleY }));
  };

  const endPan = (e: React.PointerEvent<SVGSVGElement>) => {
    if (!panRef.current) return;
    panRef.current = null;
    setPanning(false);
    svgRef.current?.releasePointerCapture(e.pointerId);
  };

  // Layout that NEVER re-centers on selection: base (overview) nodes keep
  // their stable ring positions; nodes revealed by an expansion are placed
  // as a cluster AROUND their parent, fanning outward from the map center
  // ("the relation grid opens outside the circle"). Deeper levels grow
  // around their own parent, so drilling reads as a growing branch.
  const positions = useMemo(() => {
    const map = new Map<string, { x: number; y: number }>();
    const byId = new Map(nodes.map((n) => [n.id, n]));
    const parents = parentOf ?? new Map<string, string>();
    const base = nodes
      .filter((n) => !parents.has(n.id))
      .sort((a, b) => a.id.localeCompare(b.id));
    // Two concentric base rings: symbols inside, files outside — files are
    // clickable map nodes but must not crowd the symbol web.
    const baseFiles = base.filter((n) => n.kind === "file");
    const baseSyms = base.filter((n) => n.kind !== "file");
    const radius = RADIUS * radiusK;
    const placeRing = (list: NodeDto[], r: number) => {
      const n = Math.max(list.length, 1);
      list.forEach((node, i) => {
        const angle = (2 * Math.PI * i) / n - Math.PI / 2;
        map.set(node.id, {
          x: CX + r * Math.cos(angle),
          y: CY + r * Math.sin(angle),
        });
      });
    };
    // Files always get the outer ring; when there are no files the symbols
    // use the classic single ring.
    if (baseFiles.length > 0 && baseSyms.length > 0) {
      placeRing(baseSyms, radius * 0.72);
      placeRing(baseFiles, radius * 1.18);
    } else {
      placeRing(base, radius);
    }
    // Children of every node (expansion level), in stable id order.
    // NOTE: the selected/root node is NOT moved to the center — it keeps
    // its ring position, and its relations grow around it (user rule).
    const kids = new Map<string, string[]>();
    for (const node of nodes) {
      const p = parents.get(node.id);
      if (!p || !byId.has(p)) continue;
      if (!kids.has(p)) kids.set(p, []);
      kids.get(p)!.push(node.id);
    }
    for (const list of kids.values()) list.sort();
    // Queue every node whose parent is on the map but not yet placed; the
    // loop below places parents before children (retries until progress).
    const queue: string[] = [];
    for (const node of nodes) {
      const p = parents.get(node.id);
      if (p && byId.has(p) && !map.has(node.id)) queue.push(node.id);
    }
    // Roots of the forest (branch anchors) already have positions above;
    // anything whose parent is still unplaced retries on the next pass.
    let progress = true;
    while (progress) {
      progress = false;
      for (const id of queue) {
        if (map.has(id)) continue;
        const p = parents.get(id)!;
        const pp = map.get(p);
        if (!pp) continue;
        const siblings = kids.get(p)!;
        const idx = siblings.indexOf(id);
        // Direction from the map center through the parent (outward ray).
        let dir = Math.atan2(pp.y - CY, pp.x - CX);
        if (Math.hypot(pp.x - CX, pp.y - CY) < 1) dir = -Math.PI / 2;
        // Fan siblings around the outward ray; the fan WIDENS and the
        // distance GROWS with the number of children, so a big expansion
        // (dozens of symbols) reads as an open grid outside the circle
        // instead of a collapsed dot. Cluster distance scales with the
        // layout radius so the radius slider spreads branches too.
        const spread = Math.min(
          Math.PI * 1.6,
          Math.PI * (0.45 + 0.16 * siblings.length),
        );
        const step = siblings.length > 1 ? spread / (siblings.length - 1) : 0;
        const angle =
          siblings.length > 1
            ? dir - spread / 2 + step * idx
            : dir + Math.PI / 3; // single child: slightly off-ray, less overlap
        const dist = (70 + 4 * siblings.length) * radiusK;
        map.set(id, {
          x: pp.x + dist * Math.cos(angle),
          y: pp.y + dist * Math.sin(angle),
        });
        progress = true;
      }
    }
    return { map, ordered: nodes };
  }, [nodes, rootId, radiusK, parentOf]);

  // Selection emphasis: the selected node and its 1-hop neighbors stay at
  // full opacity, everything else dims.
  const emphasis = useMemo(() => {
    if (!selectedId) return null;
    const set = new Set<string>([selectedId]);
    for (const e of edges) {
      if (e.source_id === selectedId) set.add(e.target_id);
      if (e.target_id === selectedId) set.add(e.source_id);
    }
    return set;
  }, [selectedId, edges]);

  // Branch tree: BFS from the focus node (selection, else neighborhood root)
  // over the drawn edges. The edges the BFS used form a spanning tree —
  // these are drawn as a thick accent branch (the "marker outline" the
  // user sketches), everything else fades into the background.
  const branch = useMemo(() => {
    const focus = selectedId ?? rootId;
    if (!focus) return null;
    const adj = new Map<string, { other: string; edgeId: string }[]>();
    for (const e of edges) {
      if (!adj.has(e.source_id)) adj.set(e.source_id, []);
      if (!adj.has(e.target_id)) adj.set(e.target_id, []);
      adj.get(e.source_id)!.push({ other: e.target_id, edgeId: e.id });
      adj.get(e.target_id)!.push({ other: e.source_id, edgeId: e.id });
    }
    const edgeIds = new Set<string>();
    const nodeIds = new Set<string>([focus]);
    const queue = [focus];
    while (queue.length > 0) {
      const cur = queue.shift()!;
      for (const { other, edgeId } of adj.get(cur) ?? []) {
        if (nodeIds.has(other)) continue;
        nodeIds.add(other);
        edgeIds.add(edgeId);
        queue.push(other);
      }
    }
    return { focus, edgeIds, nodeIds };
  }, [selectedId, rootId, edges]);

  const k = view.k;
  // Counter-scaled label sizes: on-screen font stays within FONT_MIN..FONT_MAX
  // regardless of zoom; the halo stroke (3px on screen) scales with the text.
  const nodeFont = clamp(12 / k, FONT_MIN / k, FONT_MAX / k);
  const nodeStroke = clamp(2 / k, 2 / FONT_MAX, 2 / FONT_MIN);
  const edgeFont = clamp(9 / k, 7 / k, 11 / k);
  const edgeStroke = clamp(3 / k, 3 / FONT_MAX, 3 / FONT_MIN);
  const labelFor = (node: NodeDto): string =>
    truncate(k > 1.5 ? node.qualified_name : node.name);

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
        <span className="map-controls" title={t("map.zoomTitle")}>
          <button
            className="btn"
            onClick={() => zoomBy(1 / K_STEP)}
            title={t("map.zoomOut")}
            aria-label={t("map.zoomOut")}
            data-testid="map-zoom-out"
          >
            −
          </button>
          <span className="map-zoom-value mono">{Math.round(k * 100)}%</span>
          <button
            className="btn"
            onClick={() => zoomBy(K_STEP)}
            title={t("map.zoomIn")}
            aria-label={t("map.zoomIn")}
            data-testid="map-zoom-in"
          >
            +
          </button>
          <button
            className="btn"
            onClick={() => setView(IDLE_VIEW)}
            title={t("map.zoomReset")}
            aria-label={t("map.zoomReset")}
            data-testid="map-zoom-reset"
          >
            ⟲
          </button>
          <label className="map-radius" title={t("map.radiusTitle")}>
            {t("map.radius")}
            <input
              type="range"
              min={R_MIN}
              max={R_MAX}
              step={0.05}
              value={radiusK}
              onChange={(e) => setRadiusK(Number(e.target.value))}
              aria-label={t("map.radiusTitle")}
              data-testid="map-radius"
            />
            <span className="mono">{radiusK.toFixed(2)}×</span>
          </label>
        </span>
      </div>
      <svg
        ref={svgRef}
        className={`map-svg${panning ? " map-panning" : ""}`}
        viewBox={`0 0 ${W} ${H}`}
        width="100%"
        height="100%"
        role="img"
        aria-label={t("map.aria")}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endPan}
        onPointerCancel={endPan}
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

        {/* Everything that pans/zooms lives in this transformed group;
            node coordinates themselves are never mutated. */}
        <g transform={`translate(${view.x} ${view.y}) scale(${k})`}>
          {edges.map((edge) => {
            const a = positions.map.get(edge.source_id);
            const b = positions.map.get(edge.target_id);
            if (!a || !b) return null;
            const touches =
              edge.source_id === selectedId || edge.target_id === selectedId;
            const onBranch = branch ? branch.edgeIds.has(edge.id) : false;
            const dimmed = branch
              ? !onBranch
              : emphasis
                ? !(emphasis.has(edge.source_id) && emphasis.has(edge.target_id))
                : false;
            const color = EDGE_COLORS[edge.edge_type] ?? DEFAULT_EDGE_COLOR;
            // Shorten the line so the arrowhead lands at the circle border.
            const dx = b.x - a.x;
            const dy = b.y - a.y;
            const len = Math.hypot(dx, dy) || 1;
            const r = 16;
            const x2 = b.x - (dx / len) * r;
            const y2 = b.y - (dy / len) * r;
            return (
              <g key={edge.id} opacity={dimmed ? 0.12 : 1}>
                {onBranch && (
                  /* Soft glow underlay: makes the branch read as one thick
                     marker stroke, like a hand-drawn outline. */
                  <line
                    x1={a.x}
                    y1={a.y}
                    x2={x2}
                    y2={y2}
                    stroke={color}
                    strokeOpacity={0.25}
                    strokeWidth={9 / Math.sqrt(k)}
                    strokeLinecap="round"
                  />
                )}
                <line
                  x1={a.x}
                  y1={a.y}
                  x2={x2}
                  y2={y2}
                  stroke={color}
                  strokeOpacity={onBranch ? 1 : touches ? 0.9 : 0.55}
                  strokeWidth={
                    (onBranch ? 4 : touches ? 2.2 : 1.2) / Math.sqrt(k)
                  }
                  strokeLinecap={onBranch ? "round" : undefined}
                  strokeDasharray={
                    edge.edge_type === "TESTS" ? "5 4" : undefined
                  }
                  markerEnd="url(#arrow)"
                />
                {/* Edge labels only where they matter: on the active branch
                    or when zoomed in — otherwise 100+ labels fog the map. */}
                {(onBranch || k >= 1.3) && (
                  <text
                    x={(a.x + b.x) / 2}
                    y={(a.y + b.y) / 2 - 5}
                    className="edge-label"
                    textAnchor="middle"
                    fontSize={edgeFont}
                    strokeWidth={edgeStroke}
                  >
                    {t(EDGE_LABEL_KEY[edge.edge_type] ?? "legend.other")}
                  </text>
                )}
              </g>
            );
          })}

          {positions.ordered.map((node) => {
            const p = positions.map.get(node.id);
            if (!p) return null;
            const selected = node.id === selectedId;
            const isRoot = node.id === rootId;
            const dim = branch
              ? !branch.nodeIds.has(node.id)
              : emphasis
                ? !emphasis.has(node.id)
                : false;
            const onBranch = branch ? branch.nodeIds.has(node.id) : false;
            const color = KIND_COLORS[node.kind] ?? DEFAULT_COLOR;
            const r = isRoot ? 17 : 13;
            // Label density control: with a big overview (100+ nodes) labels
            // only appear when zoomed in or when the node belongs to the
            // active branch — otherwise the map turns into unreadable text.
            const showLabel =
              positions.ordered.length <= 60 ||
              k >= 1.3 ||
              selected ||
              isRoot ||
              onBranch;
            const label = labelFor(node);
            return (
              <g
                key={node.id}
                className="node"
                onClick={() => {
                  // Ignore the click that ends a background pan gesture.
                  if (panMovedRef.current) return;
                  onSelect(node.id, node.kind);
                }}
                role="button"
                aria-label={node.qualified_name}
                opacity={dim ? 0.15 : 1}
              >
                {(selected || isRoot || onBranch) && (
                  <circle
                    cx={p.x}
                    cy={p.y}
                    r={r + 7}
                    fill="none"
                    stroke={isRoot ? "#f0883e" : "#58a6ff"}
                    strokeWidth={selected || isRoot ? 2 / Math.sqrt(k) : 1.2 / Math.sqrt(k)}
                    strokeOpacity={selected || isRoot ? 1 : 0.5}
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
                  strokeWidth={2 / Math.sqrt(k)}
                >
                  <title>{node.qualified_name}</title>
                </circle>
                {showLabel && (
                  <text
                    x={p.x}
                    y={p.y + r + 17}
                    textAnchor="middle"
                    className="node-label"
                    fontSize={nodeFont}
                    strokeWidth={nodeStroke}
                  >
                    {label}
                  </text>
                )}
              </g>
            );
          })}
        </g>

        {/* Legend — outside the transform so it never pans under the nodes;
            the background plate keeps it from overlapping the graph. */}
        <g
          transform={`translate(14 ${H - 16 - LEGEND_KEYS.length * 18})`}
          aria-label={t("map.legend")}
        >
          <rect
            x={-6}
            y={-14}
            width={130}
            height={LEGEND_KEYS.length * 18 + 10}
            rx={6}
            fill="#161b22"
            fillOpacity={0.92}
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
      {nodes.length === 0 ? (
        <div className="hint map-hint">{t("map.empty")}</div>
      ) : (
        <div className="hint map-panhint">{t("map.panHint")}</div>
      )}
    </div>
  );
}
