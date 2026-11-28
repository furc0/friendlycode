import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AgentClaim, EdgeDto, EdgeType, NodeDto, NodeKind } from "../types/contract";
import { useI18n, type TKey } from "../lib/i18n";
import { agentColor, agentInitials, normPath } from "../lib/presence";
import type { ShareInfo } from "../lib/share";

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
  /** Active agent claims by normalized rel path (contract v6 presence):
   *  claimed files/symbols get a colored ring + agent initials badge.
   *  Fetched for the whole workspace at once — markers never depend on
   *  which node is selected or currently opened. */
  claimsByPath?: Map<string, AgentClaim[]>;
  /** Live MCP share info (contract v8): when non-null the workspace root
   *  node gets a 📡 badge with a "Project shared: LAN :port / ngrok" tip. */
  shareInfo?: ShareInfo | null;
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
/** Minimum distance between two nodes before the collision pass pushes
 *  them apart (node diameter + breathing room for labels). */
const NODE_MIN_DIST = 34;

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
 *
 * Layout model (Obsidian local-graph style):
 *  - the base overview sits on one ring;
 *  - clicking a node opens its relations as a LOCAL GRAPH around the node
 *    itself: depth-1 neighbors form an even circle centered on the node,
 *    deeper levels fan around their own parent — link lines always run
 *    between real laid-out positions, never just highlight the ring;
 *  - everything outside the opened branch fades to near-invisible and its
 *    edges are not rendered at all (rendering cost stays proportional to
 *    the branch, not to the whole workspace).
 */
export function CenterMap({
  nodes,
  edges,
  selectedId,
  rootId,
  parentOf,
  loading,
  claimsByPath,
  shareInfo,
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
  // True only while a PAN gesture holds the pointer capture. Capture must
  // NOT be taken on pointerdown: it retargets the trailing click to the
  // SVG root, so node onClick handlers would never fire for real mouse
  // clicks (synthetic dispatched clicks in tests hide this).
  const capturedRef = useRef(false);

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
    capturedRef.current = false;
    setPanning(true);
    // NOTE: no setPointerCapture here — see capturedRef comment. Capture is
    // taken lazily once the gesture is clearly a pan (in onPointerMove).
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
      // Now it is definitely a pan: capture so the drag keeps working even
      // when the pointer leaves the SVG bounds.
      if (!capturedRef.current) {
        capturedRef.current = true;
        try {
          svg.setPointerCapture(e.pointerId);
        } catch {
          /* pointer already gone */
        }
      }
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
    if (capturedRef.current) {
      capturedRef.current = false;
      try {
        svgRef.current?.releasePointerCapture(e.pointerId);
      } catch {
        /* already released */
      }
    }
  };

  // Branch membership: the focus node, its explored ancestors (parentOf
  // chain) and every descendant revealed under it. Derived from parentOf —
  // NOT from edges — so the visible branch matches the laid-out cluster
  // exactly and base nodes never get dragged into the highlight.
  const branch = useMemo(() => {
    const focus = selectedId ?? rootId;
    if (!focus) return null;
    const parents = parentOf ?? new Map<string, string>();
    const nodeIds = new Set<string>([focus]);
    // Ancestors stay in the branch (the explored path stays visible).
    let a: string | undefined = focus;
    for (let i = 0; a && i < 12; i += 1) {
      a = parents.get(a);
      if (a) nodeIds.add(a);
    }
    // Descendants: repeat until stable — independent of parentOf insertion
    // order, so a deeper expansion chain can never leak out of the branch.
    for (let progress = true; progress; ) {
      progress = false;
      for (const [child, p] of parents) {
        if (nodeIds.has(child)) continue;
        if (nodeIds.has(p)) {
          nodeIds.add(child);
          progress = true;
        }
      }
    }
    return { focus, nodeIds };
  }, [selectedId, rootId, parentOf]);

  // Layout: base ring + Obsidian-style local graphs around expanded nodes.
  const positions = useMemo(() => {
    const map = new Map<string, { x: number; y: number }>();
    const byId = new Map(nodes.map((n) => [n.id, n]));
    const parents = parentOf ?? new Map<string, string>();
    const radius = RADIUS * radiusK;
    // Base nodes (no expansion parent) sit on the overview ring.
    const base = nodes
      .filter((n) => !parents.has(n.id) || !byId.has(parents.get(n.id)!))
      .sort((a, b) => a.id.localeCompare(b.id));
    const nBase = Math.max(base.length, 1);
    base.forEach((node, i) => {
      const angle = (2 * Math.PI * i) / nBase - Math.PI / 2;
      map.set(node.id, {
        x: CX + radius * Math.cos(angle),
        y: CY + radius * Math.sin(angle),
      });
    });
    // Children lists (stable order) for the cluster layout.
    const kids = new Map<string, string[]>();
    for (const node of nodes) {
      const p = parents.get(node.id);
      if (!p || !byId.has(p)) continue;
      if (!kids.has(p)) kids.set(p, []);
      kids.get(p)!.push(node.id);
    }
    for (const list of kids.values()) list.sort();

    // Place children of `pid` as a LOCAL GRAPH around the parent (Obsidian
    // local-graph look): an even circle centered on the parent, sized so
    // nodes never overlap, biased to the side away from the map center.
    const placeChildren = (pid: string) => {
      const list = kids.get(pid);
      if (!list || list.length === 0) return;
      const pp = map.get(pid)!;
      const pDist = Math.hypot(pp.x - CX, pp.y - CY);
      // Circle radius grows with the child count: circumference must fit
      // every node with its label (Obsidian never overlaps neighbors).
      const ring =
        Math.max(95, (list.length * (NODE_MIN_DIST + 6)) / (2 * Math.PI)) *
        radiusK;
      // Outward direction from the map center through the parent; a node
      // near the center gets no bias and uses the full circle.
      const dir = pDist < 20 ? -Math.PI / 2 : Math.atan2(pp.y - CY, pp.x - CX);
      // On the big ring: open a 260° fan OUTSIDE the circle; deep inside a
      // branch: full 360° around the parent, like Obsidian.
      const onBigRing = pDist > radius * 0.5;
      const spread = onBigRing && list.length > 1 ? Math.PI * 1.45 : Math.PI * 2;
      const closed = !onBigRing || list.length <= 1;
      const step =
        list.length > 1 ? spread / (closed && !onBigRing ? list.length : list.length - 1) : 0;
      list.forEach((id, i) => {
        // Full circle: offset each node by the golden angle fraction so
        // successive expansions do not stack children on identical spots.
        const angle =
          list.length > 1
            ? dir - spread / 2 + step * i + (closed && !onBigRing ? step / 2 : 0)
            : dir + Math.PI / 2;
        map.set(id, {
          x: pp.x + ring * Math.cos(angle),
          y: pp.y + ring * Math.sin(angle),
        });
      });
    };

    // Deeper levels: children of branch children fan around their parent,
    // away from the grandparent (radial tree, no overlap with the ring).
    const placeGrandchildren = (pid: string) => {
      const list = kids.get(pid);
      if (!list || list.length === 0) return;
      const pp = map.get(pid)!;
      const gp = parents.get(pid);
      const gpos = gp ? map.get(gp) : undefined;
      const dir = gpos
        ? Math.atan2(pp.y - gpos.y, pp.x - gpos.x)
        : Math.atan2(pp.y - CY, pp.x - CX);
      const ring =
        Math.max(70, (list.length * (NODE_MIN_DIST + 4)) / (2 * Math.PI)) *
        radiusK;
      const spread = Math.min(Math.PI * 1.6, Math.PI * (0.5 + 0.12 * list.length));
      const step = list.length > 1 ? spread / (list.length - 1) : 0;
      list.forEach((id, i) => {
        const angle = list.length > 1 ? dir - spread / 2 + step * i : dir;
        map.set(id, {
          x: pp.x + ring * Math.cos(angle),
          y: pp.y + ring * Math.sin(angle),
        });
      });
    };

    // Level order: depth-1 children around each branch node, then deeper.
    if (branch) {
      const depth1: string[] = [];
      for (const id of branch.nodeIds) {
        if (kids.has(id)) {
          const p = parents.get(id);
          // A branch node whose parent is also in the branch is deeper.
          if (!p || !branch.nodeIds.has(p)) depth1.push(id);
        }
      }
      const done = new Set<string>();
      let frontier = depth1;
      for (let level = 0; level < 6 && frontier.length > 0; level += 1) {
        const next: string[] = [];
        for (const id of frontier) {
          if (done.has(id)) continue;
          (level === 0 ? placeChildren : placeGrandchildren)(id);
          done.add(id);
          for (const c of kids.get(id) ?? []) {
            if (branch.nodeIds.has(c)) next.push(c);
          }
        }
        frontier = next;
      }
    } else {
      for (const node of base) placeChildren(node.id);
      // Any orphan children whose parent got placed meanwhile.
      for (const node of nodes) {
        if (map.has(node.id)) continue;
        const p = parents.get(node.id);
        if (p && map.has(p)) placeGrandchildren(p);
      }
    }

    // Collision pass over branch nodes only: push overlapping neighbors
    // apart (a few relaxation iterations — cheap, branch-sized).
    const ids = branch ? [...branch.nodeIds].filter((id) => map.has(id)) : [];
    for (let iter = 0; iter < 4; iter += 1) {
      for (let i = 0; i < ids.length; i += 1) {
        for (let j = i + 1; j < ids.length; j += 1) {
          const pa = map.get(ids[i])!;
          const pb = map.get(ids[j])!;
          const dx = pb.x - pa.x;
          const dy = pb.y - pa.y;
          const d = Math.hypot(dx, dy);
          if (d > 0.001 && d < NODE_MIN_DIST) {
            const push = (NODE_MIN_DIST - d) / 2;
            const ux = dx / d;
            const uy = dy / d;
            pa.x -= ux * push;
            pa.y -= uy * push;
            pb.x += ux * push;
            pb.y += uy * push;
          }
        }
      }
    }
    return { map, ordered: nodes };
  }, [nodes, rootId, selectedId, radiusK, parentOf, branch]);

  // Agent presence (contract v6): which map nodes sit on a claimed file.
  // A file node matches by its qualified_name; a symbol matches through
  // its owning file. Comparison is normalized (lowercase, forward slash),
  // so claims from the core and node paths always line up.
  const fileById = useMemo(
    () => new Map(nodes.filter((n) => n.kind === "file").map((n) => [n.id, n])),
    [nodes],
  );
  const claimsFor = useCallback(
    (node: NodeDto): AgentClaim[] => {
      if (!claimsByPath || claimsByPath.size === 0) return [];
      let rel = "";
      if (node.kind === "file") rel = node.qualified_name;
      else if (node.file_id) rel = fileById.get(node.file_id)?.qualified_name ?? "";
      if (!rel) return [];
      return claimsByPath.get(normPath(rel)) ?? [];
    },
    [claimsByPath, fileById],
  );

  // Share marker (contract v8): the workspace "root" on the map is the
  // first file node of the overview ring (the map has no dedicated
  // workspace node) — it gets the 📡 badge while the share is live.
  const shareRootId = useMemo(() => {
    if (!shareInfo) return null;
    const f = nodes
      .filter((n) => n.kind === "file")
      .sort((a, b) => a.id.localeCompare(b.id))[0];
    return f?.id ?? null;
  }, [shareInfo, nodes]);
  const shareTip = shareInfo
    ? shareInfo.mode === "ngrok"
      ? t("share.mapTipNgrok")
      : t("share.mapTipLan", { port: shareInfo.port })
    : "";

  const k = view.k;
  // Counter-scaled label sizes: on-screen font stays within FONT_MIN..FONT_MAX
  // regardless of zoom; the halo stroke (3px on screen) scales with the text.
  const nodeFont = clamp(12 / k, FONT_MIN / k, FONT_MAX / k);
  const nodeStroke = clamp(2 / k, 2 / FONT_MAX, 2 / FONT_MIN);
  const edgeFont = clamp(9 / k, 7 / k, 11 / k);
  const edgeStroke = clamp(3 / k, 3 / FONT_MAX, 3 / FONT_MIN);
  const labelFor = (node: NodeDto): string =>
    truncate(k > 1.5 ? node.qualified_name : node.name);

  // Edges to render: while a branch is open ONLY its edges are drawn at all
  // — background relations are not dimmed lines, they are absent (they come
  // back when the branch closes). This keeps the DOM proportional to the
  // branch size instead of the whole workspace.
  const drawnEdges = useMemo(() => {
    if (!branch) return edges;
    return edges.filter(
      (e) => branch.nodeIds.has(e.source_id) && branch.nodeIds.has(e.target_id),
    );
  }, [edges, branch]);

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
          {drawnEdges.map((edge) => {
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
                {branch && (
                  /* Soft glow underlay: the open branch reads as one
                     connected local graph, like Obsidian's link lines. */
                  <line
                    x1={a.x}
                    y1={a.y}
                    x2={x2}
                    y2={y2}
                    stroke={color}
                    strokeOpacity={0.22}
                    strokeWidth={8 / Math.sqrt(k)}
                    strokeLinecap="round"
                  />
                )}
                <line
                  x1={a.x}
                  y1={a.y}
                  x2={x2}
                  y2={y2}
                  stroke={color}
                  strokeOpacity={branch ? (touches ? 1 : 0.85) : 0.55}
                  strokeWidth={(branch ? (touches ? 2.6 : 1.8) : 1.2) / Math.sqrt(k)}
                  strokeLinecap={branch ? "round" : undefined}
                  strokeDasharray={
                    edge.edge_type === "TESTS" ? "5 4" : undefined
                  }
                  markerEnd="url(#arrow)"
                />
                {/* Edge labels only where they matter: on the open branch
                    or when zoomed in — otherwise labels fog the map. */}
                {(branch || k >= 1.3) && (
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
            const onBranch = branch ? branch.nodeIds.has(node.id) : true;
            // Background while a branch is open: barely visible context
            // (Obsidian dims everything the local graph does not include).
            const dim = branch ? !onBranch : false;
            const color = KIND_COLORS[node.kind] ?? DEFAULT_COLOR;
            const r = isRoot ? 17 : 13;
            const claims = claimsFor(node);
            // Labels: never on dimmed background nodes; on the branch and
            // on a plain overview they show when readable.
            const showLabel =
              !dim &&
              (onBranch || positions.ordered.length <= 60 || k >= 1.3 || selected || isRoot);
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
                opacity={dim ? 0.07 : 1}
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
                  <title>
                    {claims.length > 0
                      ? claims
                          .map((c) =>
                            c.note
                              ? t("presence.tipNote", { agent: c.agent, note: c.note })
                              : t("presence.tip", { agent: c.agent }),
                          )
                          .join("\n")
                      : node.qualified_name}
                  </title>
                </circle>
                {/* Presence ring: the file behind this node is claimed by
                    an agent (contract v6). Ring color = stable hash color
                    of the agent name. */}
                {claims.length > 0 && (
                  <circle
                    cx={p.x}
                    cy={p.y}
                    r={r + 3.5}
                    fill="none"
                    stroke={agentColor(claims[0].agent)}
                    strokeWidth={2 / Math.sqrt(k)}
                    strokeOpacity={0.9}
                    pointerEvents="none"
                  />
                )}
                {/* Agent badge with initials (up to 3 claimants), tooltip
                    "IndexerBot редактирует (fix collision)". */}
                {claims.slice(0, 3).map((c, i) => {
                  const bx = p.x + r * 0.85 + i * 9;
                  const by = p.y - r * 0.85;
                  const tip = c.note
                    ? t("presence.tipNote", { agent: c.agent, note: c.note })
                    : t("presence.tip", { agent: c.agent });
                  return (
                    <g key={`${c.agent}-${c.path}`} className="presence-badge">
                      <circle
                        cx={bx}
                        cy={by}
                        r={6}
                        fill={agentColor(c.agent)}
                        stroke="#0e1116"
                        strokeWidth={1.5 / Math.sqrt(k)}
                      >
                        <title>{tip}</title>
                      </circle>
                      <text
                        x={bx}
                        y={by + 2.6}
                        textAnchor="middle"
                        className="presence-initials"
                        fontSize={clamp(7 / k, 5 / k, 8 / k)}
                      >
                        {agentInitials(c.agent)}
                      </text>
                      {/* Invisible hit area so hover works on the badge. */}
                      <circle cx={bx} cy={by} r={9} fill="transparent">
                        <title>{tip}</title>
                      </circle>
                    </g>
                  );
                })}
                {/* Share marker (contract v8): 📡 on the workspace root
                    while the MCP server is shared (LAN/ngrok). */}
                {shareInfo && node.id === shareRootId && (
                  <g className="share-badge" pointerEvents="none">
                    <circle
                      cx={p.x - r * 0.85}
                      cy={p.y - r * 0.85}
                      r={7}
                      fill={shareInfo.mode === "ngrok" ? "#58a6ff" : "#3fb950"}
                      stroke="#0e1116"
                      strokeWidth={1.5 / Math.sqrt(k)}
                    >
                      <title>{shareTip}</title>
                    </circle>
                    <text
                      x={p.x - r * 0.85}
                      y={p.y - r * 0.85 + 3}
                      textAnchor="middle"
                      fontSize={clamp(8 / k, 6 / k, 9 / k)}
                    >
                      📡
                      <title>{shareTip}</title>
                    </text>
                  </g>
                )}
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
