import { useEffect, useMemo, useState } from "react";
import {
  CONTRACT_VERSION,
  type EdgeDto,
  type NodeDetail,
  type NodeDto,
  type SourceSnippet,
} from "../types/contract";
import { invoke } from "../lib/tauri";
import { useI18n } from "../lib/i18n";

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
  const { t } = useI18n();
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
  // Notes (contract v4): editing state for the note of the selected node.
  const [noteEditing, setNoteEditing] = useState(false);
  const [noteDraft, setNoteDraft] = useState("");
  const [noteBusy, setNoteBusy] = useState(false);
  const [noteError, setNoteError] = useState<string | null>(null);

  // Fetch the full detail from the backend whenever the selection changes.
  useEffect(() => {
    setSnippet(null);
    setSnippetError(null);
    setNoteEditing(false);
    setNoteError(null);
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

  const startNoteEdit = () => {
    setNoteDraft(detail?.note?.body ?? "");
    setNoteError(null);
    setNoteBusy(false);
    setNoteEditing(true);
  };

  const saveNote = () => {
    if (!selectedId) return;
    const forId = selectedId;
    setNoteBusy(true);
    setNoteError(null);
    invoke<import("../types/contract").NodeNote | null>("set_note", {
      query: { contract_version: CONTRACT_VERSION, node_id: forId, body: noteDraft },
    })
      .then((note) => {
        if (selectedId !== forId) return;
        setDetail((d) => (d ? { ...d, note } : d));
        setNoteEditing(false);
      })
      .catch((err: unknown) => setNoteError(err instanceof Error ? err.message : String(err)))
      .finally(() => setNoteBusy(false));
  };

  const deleteNote = () => {
    if (!selectedId) return;
    const forId = selectedId;
    setNoteBusy(true);
    setNoteError(null);
    invoke<boolean>("delete_note", {
      query: { contract_version: CONTRACT_VERSION, node_id: forId },
    })
      .then(() => {
        if (selectedId !== forId) return;
        setDetail((d) => (d ? { ...d, note: null } : d));
        setNoteEditing(false);
      })
      .catch((err: unknown) => setNoteError(err instanceof Error ? err.message : String(err)))
      .finally(() => setNoteBusy(false));
  };

  const showSource = () => {
    if (!selectedId) return;
    if (snippet) {
      setSnippet(null); // toggle: hide the already-loaded snippet
      return;
    }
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
      <aside className="panel right-panel" aria-label={t("node.title")}>
        <div className="panel-title">{t("node.title")}</div>
        <div className="hint">{t("node.empty")}</div>
      </aside>
    );
  }

  if (busy && !detail) {
    return (
      <aside className="panel right-panel" aria-label={t("node.title")}>
        <div className="panel-title">{t("node.title")}</div>
        <div className="hint">{t("node.loading")}</div>
      </aside>
    );
  }

  if (error || !detail) {
    return (
      <aside className="panel right-panel" aria-label={t("node.title")}>
        <div className="panel-title">{t("node.title")}</div>
        <div className="error">{t("node.failed", { msg: error ?? "no data" })}</div>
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
    <aside className="panel right-panel" aria-label={t("node.title")}>
      <div className="panel-title">{t("node.title")}</div>
      <div className="card">
        <div className="card-name mono">{node.qualified_name}</div>
        <div className="card-row">
          <span className={`kind-chip kind-${node.kind}`}>{t(`kind.${node.kind}` as const)}</span>
          <span className={`badge ${stateClass}`}>
            {t(`state.${node.lifecycle_state}` as const)}
          </span>
          {node.language && <span className="lang">{node.language}</span>}
        </div>
        <dl>
          {node.signature && (
            <>
              <dt>{t("node.signature")}</dt>
              <dd className="mono">{node.signature}</dd>
            </>
          )}
          {detail.location && (
            <>
              <dt>{t("node.location")}</dt>
              <dd className="mono">
                {detail.file?.rel_path ?? detail.location.path}:
                {detail.location.line}{" "}
                <button
                  className="btn"
                  title={t("node.openEditorTitle")}
                  onClick={() => {
                    /* no-op until the editor bridge lands */
                  }}
                >
                  {t("node.openEditor")}
                </button>
              </dd>
            </>
          )}
          <dt>{t("node.updated")}</dt>
          <dd className="mono">{node.updated_at}</dd>
          <dt>{t("node.id")}</dt>
          <dd className="mono">{node.id}</dd>
        </dl>

        <div className="sub-title">{t("node.note")}</div>
        {noteEditing ? (
          <div className="note-editor">
            <textarea
              className="note-textarea mono"
              rows={5}
              value={noteDraft}
              autoFocus
              aria-label={t("node.note")}
              onChange={(e) => setNoteDraft(e.target.value)}
            />
            <div className="btn-row">
              <button className="btn" onClick={saveNote} disabled={noteBusy}>
                {t("node.noteSave")}
              </button>
              <button className="btn" onClick={() => setNoteEditing(false)} disabled={noteBusy}>
                {t("node.noteCancel")}
              </button>
            </div>
          </div>
        ) : detail.note ? (
          <div className="note-view">
            <div className="note-body">{detail.note.body}</div>
            <div className="note-meta mono">{t("node.noteUpdated", { when: detail.note.updated_at })}</div>
            <div className="btn-row">
              <button className="btn" onClick={startNoteEdit} disabled={noteBusy}>
                {t("node.noteEdit")}
              </button>
              <button className="btn" onClick={deleteNote} disabled={noteBusy}>
                {t("node.noteDelete")}
              </button>
            </div>
          </div>
        ) : (
          <div className="btn-row">
            <button className="btn" onClick={startNoteEdit} disabled={noteBusy}>
              {t("node.noteAdd")}
            </button>
          </div>
        )}
        {noteError && <div className="error">{t("node.noteFailed", { msg: noteError })}</div>}

        <div className="sub-title">
          {t("node.incoming", { n: detail.incoming.length })}
        </div>
        <ul className="edge-list">
          {detail.incoming.map((e) =>
            renderEdge(e, e.source_id === node.id ? e.target_id : e.source_id, "in"),
          )}
          {detail.incoming.length === 0 && <li className="hint">{t("node.none")}</li>}
        </ul>

        <div className="sub-title">
          {t("node.outgoing", { n: detail.outgoing.length })}
        </div>
        <ul className="edge-list">
          {detail.outgoing.map((e) =>
            renderEdge(e, e.target_id === node.id ? e.source_id : e.target_id, "out"),
          )}
          {detail.outgoing.length === 0 && <li className="hint">{t("node.none")}</li>}
        </ul>
        {detail.truncated && (
          <div className="hint">{t("node.truncated")}</div>
        )}

        <div className="sub-title">{t("node.source")}</div>
        <button className="btn" onClick={showSource} disabled={snippetBusy}>
          {snippetBusy ? t("node.loadingSnip") : snippet ? t("node.hideSource") : t("node.showSource")}
        </button>
        {snippetError && <div className="error">{t("node.snippetFailed", { msg: snippetError })}</div>}
        {snippet && (
          <div className="snippet">
            {snippet.modified_since_index && (
              <div className="warn">
                ⚠ {t("node.staleWarn")}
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
        {busy && <div className="hint">{t("node.refreshing")}</div>}
      </div>
    </aside>
  );
}
