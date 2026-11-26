import { useEffect, useMemo, useRef, useState } from "react";
import {
  CONTRACT_VERSION,
  type FileEntry,
  type NodeDto,
  type NodeKind,
  type SearchHit,
} from "../types/contract";
import { invoke } from "../lib/tauri";
import { useI18n } from "../lib/i18n";

interface Props {
  workspaceId: string | null;
  onSelect: (node: NodeDto, drill?: boolean) => void;
  /** Tab shown on mount (QA deep-link via ?tab=files). */
  initialTab?: Tab;
  /** Currently selected symbol (drives the branch highlight), null = none. */
  focusNodeId?: string | null;
  /** File ids related to the selected symbol (its file + incoming/outgoing). */
  focusFileIds?: string[];
  /** Ancestor chain of the selected symbol (symbol → … → file): the tree
   *  auto-expands these rows so the selection is visible where it lives. */
  focusChain?: string[];
}

type Tab = "search" | "files";

const KIND_OPTIONS: NodeKind[] = [
  "file",
  "class",
  "method",
  "function",
  "test",
  "trait",
  "interface",
  "enum",
  "constant",
  "variable",
];

// ---------------------------------------------------------------------------
// File tree built from flat rel_path entries
// ---------------------------------------------------------------------------

interface DirNode {
  name: string;
  path: string;
  dirs: Map<string, DirNode>;
  files: FileEntry[];
}

function buildTree(entries: FileEntry[]): DirNode {
  const root: DirNode = { name: "", path: "", dirs: new Map(), files: [] };
  for (const e of entries) {
    const parts = e.rel_path.split("/");
    let cur = root;
    for (let i = 0; i < parts.length - 1; i += 1) {
      const seg = parts[i];
      const path = cur.path ? `${cur.path}/${seg}` : seg;
      let next = cur.dirs.get(seg);
      if (!next) {
        next = { name: seg, path, dirs: new Map(), files: [] };
        cur.dirs.set(seg, next);
      }
      cur = next;
    }
    cur.files.push(e);
  }
  return root;
}

/** Parent directory paths of a repo-relative file path ("a/b/c.rs" -> a, a/b). */
function dirPathsWithBase(relPath: string): string[] {
  const parts = relPath.split("/");
  const out: string[] = [];
  for (let i = 0; i < parts.length - 1; i += 1) {
    out.push(parts.slice(0, i + 1).join("/"));
  }
  return out;
}

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

export function LeftPanel({
  workspaceId,
  onSelect,
  initialTab = "search",
  focusNodeId = null,
  focusFileIds = [],
  focusChain = [],
}: Props) {
  const { t } = useI18n();
  const [tab, setTab] = useState<Tab>(initialTab);

  // --- Search tab state ---------------------------------------------------
  const [text, setText] = useState("");
  const [kindFilter, setKindFilter] = useState<NodeKind | "">("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [busy, setBusy] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);

  // --- Files tab state ----------------------------------------------------
  const [files, setFiles] = useState<FileEntry[]>([]);
  const [filesBusy, setFilesBusy] = useState(false);
  const [filesError, setFilesError] = useState<string | null>(null);
  const [manualDirs, setManualDirs] = useState<Set<string>>(
    new Set(["src", "tests"]),
  );
  // Auto-expanded by the selected symbol: collapses when another symbol is
  // selected, while manual expansions above survive.
  const [autoDirs, setAutoDirs] = useState<Set<string>>(new Set());
  const [autoRows, setAutoRows] = useState<Set<string>>(new Set());
  const [manualRows, setManualRows] = useState<Set<string>>(new Set());
  // Children cache for expanded file/symbol rows (list_children results).
  const [childrenMap, setChildrenMap] = useState<Map<string, NodeDto[]>>(
    new Map(),
  );
  const pendingChildren = useRef<Set<string>>(new Set());

  const focusFileSet = useMemo(() => new Set(focusFileIds), [focusFileIds]);
  const expandedDirs = useMemo(
    () => new Set([...manualDirs, ...autoDirs]),
    [manualDirs, autoDirs],
  );
  const expandedRows = useMemo(
    () => new Set([...manualRows, ...autoRows]),
    [manualRows, autoRows],
  );

  // When the selection changes, auto-expand the branch down to every related
  // file (its directories + the file row itself = its symbols) and along the
  // ancestor chain of the selected symbol. In drill mode App merges the new
  // related files into the old ones, so explored branches survive.
  useEffect(() => {
    if (focusFileIds.length === 0 && focusChain.length === 0) {
      setAutoDirs(new Set());
      setAutoRows(new Set());
      return;
    }
    const dirs = new Set<string>();
    const rows = new Set<string>();
    for (const fid of focusFileIds) {
      const f = files.find((x) => x.id === fid);
      if (f) {
        for (const d of dirPathsWithBase(f.rel_path)) dirs.add(d);
        rows.add(fid);
      }
    }
    for (const id of focusChain) rows.add(id);
    setAutoDirs(dirs);
    setAutoRows(rows);
    // Re-runs only when the selection or the file list changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusNodeId, focusFileIds, focusChain, files]);

  // Load children of every expanded row that isn't cached yet.
  useEffect(() => {
    for (const rowId of expandedRows) {
      if (childrenMap.has(rowId) || pendingChildren.current.has(rowId)) continue;
      pendingChildren.current.add(rowId);
      invoke<{ nodes: NodeDto[] }>("list_children", {
        query: {
          contract_version: CONTRACT_VERSION,
          parent_id: rowId,
          limit: 100,
        },
      })
        .then((res) => {
          setChildrenMap((prev) => {
            const next = new Map(prev);
            next.set(rowId, res.nodes);
            return next;
          });
        })
        .catch(() => {
          /* a failed branch just renders empty */
        })
        .finally(() => {
          pendingChildren.current.delete(rowId);
        });
    }
  }, [expandedRows, childrenMap]);

  // Debounce search input by 200ms before hitting the backend.
  useEffect(() => {
    if (text.trim().length === 0) {
      setHits([]);
      setSearchError(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      setBusy(true);
      invoke<SearchHit[]>("search_nodes", {
        query: {
          contract_version: CONTRACT_VERSION,
          text,
          kinds: kindFilter ? [kindFilter] : [],
          limit: 50,
        },
      })
        .then((h) => {
          if (!cancelled) {
            setHits(h);
            setSearchError(null);
          }
        })
        .catch((err: unknown) => {
          if (!cancelled) {
            setHits([]);
            setSearchError(err instanceof Error ? err.message : String(err));
          }
        })
        .finally(() => {
          if (!cancelled) setBusy(false);
        });
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [text, kindFilter]);

  // Load the file list when the Files tab is opened (or workspace changes).
  useEffect(() => {
    if (tab !== "files" || !workspaceId) return;
    let cancelled = false;
    setFilesBusy(true);
    invoke<FileEntry[]>("list_files", {
      query: { contract_version: CONTRACT_VERSION, workspace_id: workspaceId },
    })
      .then((f) => {
        if (!cancelled) {
          setFiles(f);
          setFilesError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled)
          setFilesError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setFilesBusy(false);
      });
    return () => {
      cancelled = true;
    };
  }, [tab, workspaceId]);

  const tree = useMemo(() => buildTree(files), [files]);

  const toggleDir = (path: string) => {
    // Manual toggle wins over the auto state: closing removes from both,
    // opening records a manual expansion that survives selection changes.
    const open = expandedDirs.has(path);
    setAutoDirs((prev) => {
      if (!open && !prev.has(path)) return prev;
      const next = new Set(prev);
      next.delete(path);
      return next;
    });
    setManualDirs((prev) => {
      const next = new Set(prev);
      if (open) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  const toggleRow = (rowId: string) => {
    const open = expandedRows.has(rowId);
    setAutoRows((prev) => {
      if (!open && !prev.has(rowId)) return prev;
      const next = new Set(prev);
      next.delete(rowId);
      return next;
    });
    setManualRows((prev) => {
      const next = new Set(prev);
      if (open) next.delete(rowId);
      else next.add(rowId);
      return next;
    });
  };

  const fileToNode = (f: FileEntry): NodeDto => ({
    id: f.id,
    kind: "file",
    canonical_key: `file:${f.rel_path}`,
    name: f.name,
    qualified_name: f.rel_path,
    workspace_id: f.workspace_id,
    file_id: f.id,
    parent_id: null,
    language: f.language,
    source_range: null,
    signature: null,
    content_hash: f.content_hash,
    extractor_version: "mock-0.1.0",
    lifecycle_state: f.lifecycle_state,
    created_at: f.updated_at,
    updated_at: f.updated_at,
  });

  /** Symbol/module child row: rendered INSIDE an expanded branch, so a click
   *  here is a deeper dive (drill=true) — the branch grows, not resets. */
  const renderChild = (n: NodeDto, depth: number) => {
    const expandable = ["file", "module", "class", "trait", "enum", "interface"].includes(n.kind);
    const open = expandable && expandedRows.has(n.id);
    const focused = focusNodeId === n.id;
    const hl = focusFileSet.has(n.id);
    return (
      <li key={n.id}>
        <button
          className={`tree-row tree-symbol${hl ? " tree-file-hl" : ""}${focused ? " tree-symbol-hl" : ""}`}
          style={{ paddingLeft: 10 + depth * 14 }}
          onClick={() => {
            onSelect(n, true);
            if (expandable) toggleRow(n.id);
          }}
          title={n.qualified_name}
          data-testid={hl ? "file-hl" : undefined}
        >
          <span className="tree-caret">
            {expandable ? (open ? "▾" : "▸") : "·"}
          </span>
          <span className={`kind-chip kind-${n.kind}`}>{n.kind}</span>
          <span className="tree-name mono">{n.name}</span>
        </button>
        {open && (
          <>
            {(childrenMap.get(n.id) ?? []).map((c) =>
              renderChild(c, depth + 1),
            )}
          </>
        )}
      </li>
    );
  };

  const renderFile = (f: FileEntry, depth: number) => {
    const removed = f.lifecycle_state === "removed";
    const hl = focusFileSet.has(f.id);
    const open = expandedRows.has(f.id);
    return (
      <li key={f.id}>
        <button
          className={`tree-row tree-file${removed ? " tree-removed" : ""}${hl ? " tree-file-hl" : ""}`}
          style={{ paddingLeft: 10 + depth * 14 }}
          onClick={() => {
            if (removed) return;
            // A highlighted file is part of the current focus branch:
            // clicking it dives deeper (merge); a plain file resets the
            // branches to its own relations. A highlighted file is already
            // auto-expanded — no manual toggle (avoids a collapse/re-open
            // flicker frame).
            onSelect(fileToNode(f), hl);
            if (!hl) toggleRow(f.id);
          }}
          disabled={removed}
          title={removed ? t("files.removedTitle") : f.rel_path}
          data-testid={hl ? "file-hl" : undefined}
        >
          <span className="tree-caret">{removed ? "" : open ? "▾" : "▸"}</span>
          <span className="tree-name mono">{f.name}</span>
          <span className="tree-meta mono">{f.symbol_count}</span>
          {removed && <span className="badge badge-removed">{t("state.removed")}</span>}
        </button>
        {open && !removed && (
          <>
            {(childrenMap.get(f.id) ?? []).map((c) =>
              renderChild(c, depth + 1),
            )}
          </>
        )}
      </li>
    );
  };

  return (
    <aside className="panel left-panel" aria-label="Search and files">
      <div className="tabs" role="tablist">
        <button
          role="tab"
          aria-selected={tab === "search"}
          className={`tab${tab === "search" ? " tab-active" : ""}`}
          onClick={() => setTab("search")}
          title={t("tabs.searchTitle")}
        >
          {t("tabs.search")}
        </button>
        <button
          role="tab"
          aria-selected={tab === "files"}
          className={`tab${tab === "files" ? " tab-active" : ""}`}
          onClick={() => setTab("files")}
          title={t("tabs.filesTitle")}
        >
          {t("tabs.files")}
        </button>
      </div>

      {tab === "search" && (
        <>
          <input
            className="search-input"
            type="text"
            placeholder={t("search.placeholder")}
            value={text}
            onChange={(e) => setText(e.target.value)}
            aria-label={t("search.aria")}
          />
          <select
            className="kind-select"
            value={kindFilter}
            onChange={(e) => setKindFilter(e.target.value as NodeKind | "")}
            aria-label={t("search.kindAria")}
          >
            <option value="">{t("search.allKinds")}</option>
            {KIND_OPTIONS.map((k) => (
              <option key={k} value={k}>
                {t(`kind.${k}` as const)}
              </option>
            ))}
          </select>
          {busy && <div className="hint">{t("search.searching")}</div>}
          {searchError && <div className="error">{t("search.failed", { msg: searchError })}</div>}
          <ul className="hit-list">
            {hits.map((hit) => (
              <li key={hit.node.id}>
                <button
                  className="hit"
                  onClick={() => onSelect(hit.node)}
                  title={hit.node.qualified_name}
                  data-testid={focusNodeId === hit.node.id ? "symbol-focus" : undefined}
                >
                  <span className="hit-top">
                    <span className={`kind-chip kind-${hit.node.kind}`}>
                      {hit.node.kind}
                    </span>
                    <span className="hit-name mono">{hit.node.name}</span>
                    <span className="hit-score mono">{hit.score}</span>
                  </span>
                  <span className="hit-path mono">{hit.node.qualified_name}</span>
                </button>
              </li>
            ))}
            {!busy && !searchError && text.trim().length > 0 && hits.length === 0 && (
              <li className="hint">{t("search.none")}</li>
            )}
            {!busy && hits.length > 0 && (
              <li className="hint">{t("search.results", { n: hits.length })}</li>
            )}
          </ul>
        </>
      )}

      {tab === "files" && (
        <>
          {filesBusy && <div className="hint">{t("files.loading")}</div>}
          {filesError && <div className="error">{t("files.failed", { msg: filesError })}</div>}
          <ul className="tree" aria-label={t("files.aria")}>
            {!filesBusy && !filesError && (
              <>
                {[...tree.dirs.values()]
                  .sort((a, b) => a.name.localeCompare(b.name))
                  .map((d) => (
                    <DirRow
                      key={d.path}
                      dir={d}
                      depth={0}
                      expanded={expandedDirs}
                      onToggle={toggleDir}
                      renderFile={renderFile}
                    />
                  ))}
                {tree.files.map((f) => renderFile(f, 0))}
                {files.length === 0 && <li className="hint">{t("files.none")}</li>}
              </>
            )}
          </ul>
        </>
      )}
    </aside>
  );
}

function DirRow({
  dir,
  depth,
  expanded,
  onToggle,
  renderFile,
}: {
  dir: DirNode;
  depth: number;
  expanded: Set<string>;
  onToggle: (path: string) => void;
  renderFile: (f: FileEntry, depth: number) => JSX.Element;
}) {
  const open = expanded.has(dir.path);
  const dirs = [...dir.dirs.values()].sort((a, b) => a.name.localeCompare(b.name));
  const files = [...dir.files].sort((a, b) => a.name.localeCompare(b.name));
  return (
    <>
      <li>
        <button
          className="tree-row tree-dir"
          style={{ paddingLeft: 10 + depth * 14 }}
          onClick={() => onToggle(dir.path)}
          aria-expanded={open}
        >
          <span className="tree-caret">{open ? "▾" : "▸"}</span>
          <span className="tree-name mono">{dir.name}</span>
        </button>
      </li>
      {open && (
        <>
          {dirs.map((d) => (
            <DirRow
              key={d.path}
              dir={d}
              depth={depth + 1}
              expanded={expanded}
              onToggle={onToggle}
              renderFile={renderFile}
            />
          ))}
          {files.map((f) => renderFile(f, depth + 1))}
        </>
      )}
    </>
  );
}
