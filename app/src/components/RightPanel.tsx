import { useMemo } from "react";
import type { EdgeDto, EdgeType, NodeDto } from "../types/contract";

interface Props {
  node: NodeDto | null;
  nodes: NodeDto[];
  edges: EdgeDto[];
  onSelect: (id: string) => void;
}

export function RightPanel({ node, nodes, edges, onSelect }: Props) {
  const byId = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);

  const { incoming, outgoing } = useMemo(() => {
    if (!node)
      return { incoming: [] as EdgeDto[], outgoing: [] as EdgeDto[] };
    return {
      incoming: edges.filter((e) => e.target_id === node.id),
      outgoing: edges.filter((e) => e.source_id === node.id),
    };
  }, [node, edges]);

  if (!node) {
    return (
      <aside className="panel right-panel" aria-label="Node details">
        <div className="panel-title">Node</div>
        <div className="hint">select a node to inspect it</div>
      </aside>
    );
  }

  const renderEdge = (edge: EdgeDto, otherId: string, dir: "in" | "out") => {
    const other = byId.get(otherId);
    const type: EdgeType = edge.edge_type;
    return (
      <li key={`${dir}-${edge.id}`}>
        <button
          className="link mono"
          onClick={() => onSelect(otherId)}
          disabled={!other}
        >
          <span className="edge-type">{type}</span>
          <span className="link-name">
            {other ? other.qualified_name : otherId}
          </span>
        </button>
      </li>
    );
  };

  return (
    <aside className="panel right-panel" aria-label="Node details">
      <div className="panel-title">Node</div>
      <div className="card">
        <div className="card-name mono">{node.name}</div>
        <div className="card-row">
          <span className={`kind-chip kind-${node.kind}`}>{node.kind}</span>
          {node.language && <span className="lang">{node.language}</span>}
        </div>
        <dl>
          <dt>qualified name</dt>
          <dd className="mono">{node.qualified_name}</dd>
          <dt>id</dt>
          <dd className="mono">{node.id}</dd>
          <dt>state</dt>
          <dd>{node.lifecycle_state}</dd>
          {node.signature && (
            <>
              <dt>signature</dt>
              <dd className="mono">{node.signature}</dd>
            </>
          )}
          {node.source_range && (
            <>
              <dt>range</dt>
              <dd className="mono">
                L{node.source_range.start_line}–{node.source_range.end_line}
              </dd>
            </>
          )}
        </dl>

        <div className="sub-title">Incoming ({incoming.length})</div>
        <ul className="edge-list">
          {incoming.map((e) => renderEdge(e, e.source_id, "in"))}
          {incoming.length === 0 && <li className="hint">none</li>}
        </ul>

        <div className="sub-title">Outgoing ({outgoing.length})</div>
        <ul className="edge-list">
          {outgoing.map((e) => renderEdge(e, e.target_id, "out"))}
          {outgoing.length === 0 && <li className="hint">none</li>}
        </ul>
      </div>
    </aside>
  );
}
