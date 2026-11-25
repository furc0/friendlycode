import { useEffect, useMemo, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type NodeDetail,
  type NodeDto,
  type SourceSnippet,
} from "../types/contract";
import { invoke } from "../lib/tauri";

interface Props {
  /** Currently selected node id (null = nothing selected). */
  selectedId: string | null;
  /** Known nodes (for labels of related nodes; detail itself comes from backend). */
  nodes: NodeDto[];
  onSelect: (id: string) => void;
}

function evidenceLoc(e: EdgeDto, byId: Map<string, NodeDto>): string | null {
  const ev = e.evidence[0];
  if (!ev) return null;
  const file = ev.file_id ? byId.get(ev.file_id) : undefined;
  if (file && ev.range) return `${file.qualified_name}:${ev.range.start_line}`;
  if (ev.range) return `L${ev.range.start_line}`;
  if (ev.detail) return ev.detail;
  return null;
}

export function RightPanel({ selectedId, nodes, onSelect }: Props) {
  const [detail, setDetail] = useState<NodeDetail | null>(null);
  const byId = useMemo(
    () => new Map(nodes.map((n) => [n.id, n])),
    [nodes],
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [snippet, setSnippet] = useState<SourceSnippet | null>(null);
  const [snippetBusy, setSnippetBusy] = useState(false);
  const [snippetError, setSnippetError] = useState<string | null>(null);

  // Fetch the full detail from the backend whenever the selection changes.
  useEffect(() => {
    setSnippet(null);
    setSnippetError(null);
    if (!selectedId) {
      setDetail(null);
      setError(null);
      return;
    }
    let cancelled = false;
    setBusy(true);
    invoke<NodeDetail>("get_node_detail", {
      query: { contract_version: CONTRACT_VERSION, node_id: selectedId, limit: 20 },
    })
      .then((d) => {
        if (!cancelled) {
          setDetail(d);
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setDetail(null);
          setError(err instanceof Error ? err.message : String(err));
        }
      })
      .finally(() => {
        if (!cancelled) setBusy(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId]);

  const showSource = () => {
    if (!selectedId) return;
    const forId = selectedId;
    setSnippetBusy(true);
    setSnippetError(null);
    invoke<SourceSnippet>("get_source_snippet", {
      query: { contract_version: CONTRACT_VERSION, node_id: selectedId },
    })
      .then((s) => {
        // Ignore late responses for a node that is no longer selected.
        if (s.node_id !== forId) return;
        setSnippet(s);
        setSnippetError(null);
      })
      .catch((err: unknown) =>
        setSnippetError(err instanceof Error ? err.message : String(err)),
      )
      .finally(() => setSnippetBusy(false));
  };

  if (!selectedId) {
    return (
      <aside className="panel right-panel" aria-label="Node details">
        <div className="panel-title">Node</div>
        <div className="hint">select a node to inspect it</div>
      </aside>
    );
  }

  if (busy && !detail) {
    return (
      <aside className="panel right-panel" aria-label="Node details">
        <div className="panel-title">Node</div>
        <div className="hint">loading detail…</div>
      </aside>
    );
  }

  if (error || !detail) {
    return (
      <aside className="panel right-panel" aria-label="Node details">
        <div className="panel-title">Node</div>
        <div className="error">get_node_detail failed: {error ?? "no data"}</div>
      </aside>
    );
  }

  const node = detail.node;
  const stateClass =
    node.lifecycle_state === "current"
      ? "badge-current"
      : node.lifecycle_state === "removed"
        ? "badge-removed"
        : "badge-stale";

  const renderEdge = (edge: EdgeDto, otherId: string, dir: "in" | "out") => {
    const loc = evidenceLoc(edge, byId);
    const other = byId.get(otherId);
    return (
      <li key={`${dir}-${edge.id}`} className="edge-item">
        <button
          className="link mono"
          onClick={() => onSelect(otherId)}
          title={edge.evidence[0]?.detail ?? undefined}
        >
          <span className="edge-type">{edge.edge_type}</span>
          <span className="link-name">{other?.qualified_name ?? otherId}</span>
        </button>
        {loc && <div className="evidence mono">{loc}</div>}
      </li>
    );
  };

  const snippetLines = snippet ? snippet.text.replace(/\n+$/, "").split("\n") : [];

  return (
    <aside className="panel right-panel" aria-label="Node details">
      <div className="panel-title">Node</div>
      <div className="card">
        <div className="card-name mono">{node.qualified_name}</div>
        <div className="card-row">
          <span className={`kind-chip kind-${node.kind}`}>{node.kind}</span>
          <span className={`badge ${stateClass}`}>{node.lifecycle_state}</span>
          {node.language && <span className="lang">{node.language}</span>}
        </div>
        <dl>
          {node.signature && (
            <>
              <dt>signature</dt>
              <dd className="mono">{node.signature}</dd>
            </>
          )}
          {detail.location && (
            <>
              <dt>location</dt>
              <dd className="mono">
                {detail.file?.rel_path ?? detail.location.path}:
                {detail.location.line}{" "}
                <button
                  className="btn"
                  title="Open in editor is not wired in mock mode"
                  onClick={() => {
                    /* no-op in mock mode */
                  }}
                >
                  Open in editor
                </button>
              </dd>
            </>
          )}
          <dt>updated</dt>
          <dd className="mono">{node.updated_at}</dd>
          <dt>id</dt>
          <dd className="mono">{node.id}</dd>
        </dl>

        <div className="sub-title">
          Why this relation — incoming ({detail.incoming.length})
        </div>
        <ul className="edge-list">
          {detail.incoming.map((e) =>
            renderEdge(e, e.source_id === node.id ? e.target_id : e.source_id, "in"),
          )}
          {detail.incoming.length === 0 && <li className="hint">none</li>}
        </ul>

        <div className="sub-title">
          Outgoing ({detail.outgoing.length})
        </div>
        <ul className="edge-list">
          {detail.outgoing.map((e) =>
            renderEdge(e, e.target_id === node.id ? e.source_id : e.target_id, "out"),
          )}
          {detail.outgoing.length === 0 && <li className="hint">none</li>}
        </ul>
        {detail.truncated && (
          <div className="hint">relation list truncated by limit</div>
        )}

        <div className="sub-title">Source</div>
        <button className="btn" onClick={showSource} disabled={snippetBusy}>
          {snippetBusy ? "loading…" : "Show source"}
        </button>
        {snippetError && <div className="error">snippet failed: {snippetError}</div>}
        {snippet && (
          <div className="snippet">
            {snippet.modified_since_index && (
              <div className="warn">
                ⚠ file changed on disk since indexing — view may be stale
              </div>
            )}
            <div className="snippet-path mono">
              {snippet.rel_path}:{snippet.start_line}–{snippet.end_line}
            </div>
            <pre className="snippet-pre mono">
              {snippetLines.map((line, i) => (
                <div key={i} className="snippet-line">
                  <span className="ln">{snippet.start_line + i}</span>
                  <span className="code">{line}</span>
                </div>
              ))}
            </pre>
          </div>
        )}
        {busy && <div className="hint">refreshing…</div>}
      </div>
    </aside>
  );
}
