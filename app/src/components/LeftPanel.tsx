import { useEffect, useState } from "react";
import { CONTRACT_VERSION, type NodeDto, type SearchHit } from "../types/contract";
import { invoke } from "../lib/tauri";

interface Props {
  onSelect: (node: NodeDto) => void;
}

export function LeftPanel({ onSelect }: Props) {
  const [text, setText] = useState("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [busy, setBusy] = useState(false);

  // Debounce search input by 200ms before hitting the backend.
  useEffect(() => {
    if (text.trim().length === 0) {
      setHits([]);
      return;
    }
    const timer = window.setTimeout(() => {
      setBusy(true);
      invoke<SearchHit[]>("search_nodes", {
        query: {
          contract_version: CONTRACT_VERSION,
          text,
          kinds: [],
          limit: 50,
        },
      })
        .then(setHits)
        .catch(() => setHits([]))
        .finally(() => setBusy(false));
    }, 200);
    return () => window.clearTimeout(timer);
  }, [text]);

  return (
    <aside className="panel left-panel" aria-label="Search">
      <div className="panel-title">Search</div>
      <input
        className="search-input"
        type="text"
        placeholder="symbol name…"
        value={text}
        onChange={(e) => setText(e.target.value)}
        aria-label="Search symbols"
      />
      {busy && <div className="hint">searching…</div>}
      <ul className="hit-list">
        {hits.map((hit) => (
          <li key={hit.node.id}>
            <button
              className="hit"
              onClick={() => onSelect(hit.node)}
              title={hit.node.qualified_name}
            >
              <span className={`kind-chip kind-${hit.node.kind}`}>
                {hit.node.kind}
              </span>
              <span className="hit-name mono">{hit.node.name}</span>
              <span className="hit-path mono">
                {hit.node.qualified_name}
              </span>
            </button>
          </li>
        ))}
        {!busy && text.trim().length > 0 && hits.length === 0 && (
          <li className="hint">no matches</li>
        )}
      </ul>
    </aside>
  );
}
