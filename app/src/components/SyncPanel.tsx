import { useCallback, useEffect, useRef, useState } from "react";
import { useI18n } from "../lib/i18n";
import {
  syncConflicts,
  syncNow,
  syncResolve,
  syncSetConfig,
  useSync,
  type SyncConflict,
} from "../lib/sync";

interface Props {
  /** Whether this section is the visible tab — the 10 s status poll runs
   *  only while true (the interval is cleaned up on tab change/unmount). */
  active: boolean;
}

/** Format an ISO timestamp for the status block (short local form). */
function fmtTime(iso: string | null): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString();
}

/**
 * SyncPanel — peer-to-peer sync settings embedded into SharePanel as the
 * "Sync" tab: peer URL + code + self name + enable switch, a manual run
 * button, the last-run status block and the open-conflict list with
 * mine/theirs resolution.
 *
 * Robustness rules (a React crash from hooks-after-early-return already
 * happened once in this project):
 *  - every hook runs unconditionally at the top of the component;
 *  - every sync_* invoke is caught — while the Rust engine is not built the
 *    panel renders an "engine unavailable" stub instead of throwing.
 */
export function SyncPanel({ active }: Props) {
  const { t } = useI18n();
  const { status, unavailable, refresh } = useSync(active);

  // --- config form -----------------------------------------------------------
  const [peerUrl, setPeerUrl] = useState("");
  const [peerKey, setPeerKey] = useState("");
  const [selfName, setSelfName] = useState("");
  const [enabled, setEnabled] = useState(false);
  const [saving, setSaving] = useState(false);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [savedFlash, setSavedFlash] = useState(false);

  // --- conflicts -------------------------------------------------------------
  const [conflicts, setConflicts] = useState<SyncConflict[]>([]);
  const [conflictError, setConflictError] = useState<string | null>(null);
  const [resolvingId, setResolvingId] = useState<string | null>(null);

  // Prefill the form from the engine once the first status arrives (and only
  // while the user has not typed/toggled anything yet — peerKey is never
  // echoed back by the engine, so it always starts empty).
  const touchedRef = useRef(false);
  useEffect(() => {
    if (!status || touchedRef.current) return;
    setPeerUrl((v) => (v ? v : status.peer_url ?? ""));
    setEnabled(status.enabled);
  }, [status]);

  const loadConflicts = useCallback(async () => {
    try {
      const list = await syncConflicts("open");
      setConflicts(list);
      setConflictError(null);
    } catch (e) {
      // Engine missing: keep the list empty, the stub banner already shows.
      setConflicts([]);
      setConflictError(e instanceof Error ? e.message : String(e));
    }
  }, []);

  // Refresh the conflict list whenever the section becomes visible and after
  // every manual run (conflicts_open in status drives the counter below).
  useEffect(() => {
    if (active) void loadConflicts();
  }, [active, loadConflicts, status?.conflicts_open]);

  const save = useCallback(async () => {
    setSaving(true);
    setError(null);
    try {
      await syncSetConfig({
        peer_url: peerUrl.trim(),
        peer_key: peerKey.trim(),
        enabled,
        self_name: selfName.trim(),
      });
      setSavedFlash(true);
      window.setTimeout(() => setSavedFlash(false), 1600);
      await refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }, [peerUrl, peerKey, enabled, selfName, refresh]);

  const runNow = useCallback(async () => {
    setRunning(true);
    setError(null);
    try {
      await syncNow();
      await refresh();
      await loadConflicts();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setRunning(false);
    }
  }, [refresh, loadConflicts]);

  const resolve = useCallback(
    async (id: string, choice: "mine" | "theirs") => {
      setResolvingId(id);
      setConflictError(null);
      try {
        await syncResolve(id, choice);
        await loadConflicts();
        await refresh();
      } catch (e) {
        setConflictError(e instanceof Error ? e.message : String(e));
      } finally {
        setResolvingId(null);
      }
    },
    [loadConflicts, refresh],
  );

  // NOTE: all hooks above run on every render — nothing below may add one.
  const conflictsOpen = status?.conflicts_open ?? conflicts.length;

  return (
    <div className="sync-panel" data-testid="sync-panel">
      <p className="hint">{t("sync.subtitle")}</p>

      {unavailable && (
        <div className="error sync-error" data-testid="sync-unavailable">
          {t("sync.engineUnavailable")}
        </div>
      )}

      {/* --- connection form ------------------------------------------------- */}
      <label className="share-field">
        <span>{t("sync.peerUrl")}</span>
        <input
          className="talk-input mono"
          type="text"
          placeholder={t("sync.peerUrlPlaceholder")}
          value={peerUrl}
          onChange={(e) => {
            touchedRef.current = true;
            setPeerUrl(e.target.value);
          }}
          data-testid="sync-url"
        />
      </label>
      <div className="share-row">
        <label className="share-field share-field-code">
          <span>{t("sync.peerKey")}</span>
          <input
            className="talk-input mono"
            type="password"
            maxLength={64}
            autoComplete="off"
            placeholder={t("sync.peerKeyPlaceholder")}
            value={peerKey}
            onChange={(e) => setPeerKey(e.target.value)}
            data-testid="sync-key"
          />
        </label>
        <label className="share-field">
          <span>{t("sync.selfName")}</span>
          <input
            className="talk-input"
            type="text"
            maxLength={64}
            placeholder={t("sync.selfNamePlaceholder")}
            value={selfName}
            onChange={(e) => setSelfName(e.target.value)}
            data-testid="sync-self-name"
          />
        </label>
      </div>

      <div className="share-row sync-controls">
        <button
          className="btn toggle"
          role="switch"
          aria-checked={enabled}
          aria-pressed={enabled}
          onClick={() => {
            touchedRef.current = true;
            setEnabled((v) => !v);
          }}
          data-testid="sync-enable"
        >
          <span className="toggle-dot" aria-hidden="true" />
          {t("sync.enable")}
        </button>
        <button
          className="btn btn-primary"
          onClick={() => void save()}
          disabled={saving}
          data-testid="sync-save"
        >
          {savedFlash ? t("sync.saved") : t("sync.save")}
        </button>
        <button
          className="btn"
          onClick={() => void runNow()}
          disabled={running || unavailable}
          data-testid="sync-now"
        >
          {running ? t("sync.running") : t("sync.now")}
        </button>
      </div>
      {error && (
        <div className="error sync-error" data-testid="sync-error">
          {error}
        </div>
      )}

      {/* --- last-run status --------------------------------------------------- */}
      <div className="share-status" data-testid="sync-status">
        <div className="share-status-head">
          <span
            className={`sync-dot ${
              status
                ? status.last_error
                  ? "err"
                  : status.enabled
                    ? "ok"
                    : "off"
                : "off"
            }`}
            aria-hidden="true"
          />
          <span className="share-running">
            {status?.enabled ? t("sync.on") : t("sync.off")}
          </span>
          <span className="share-mode-tag mono">
            {t("sync.lastRun", { time: fmtTime(status?.last_run_at ?? null) })}
          </span>
        </div>
        {status?.last_error && (
          <div className="sync-last-error" data-testid="sync-last-error">
            {status.last_error}
          </div>
        )}
        <div className="sync-counters">
          <span className="sync-counter" title={t("sync.pullTitle")}>
            {t("sync.pull")}:{" "}
            {status?.last_pull
              ? `${status.last_pull.threads}/${status.last_pull.messages}/${status.last_pull.notes}/${status.last_pull.files}`
              : "—"}
          </span>
          <span className="sync-counter" title={t("sync.pushTitle")}>
            {t("sync.push")}:{" "}
            {status?.last_push
              ? `${status.last_push.files}/${status.last_push.notes}`
              : "—"}
          </span>
          <span
            className={`sync-counter${conflictsOpen > 0 ? " warn" : ""}`}
            data-testid="sync-conflicts-count"
          >
            {t("sync.conflicts")}: {conflictsOpen}
          </span>
        </div>
      </div>

      {/* --- open conflicts ------------------------------------------------------ */}
      <div className="share-section-title">{t("sync.conflicts")}</div>
      {conflictError && (
        <div className="error sync-error" data-testid="sync-conflict-error">
          {conflictError}
        </div>
      )}
      <div className="sync-conflicts" data-testid="sync-conflict-list">
        {conflicts.length === 0 ? (
          <p className="hint">{t("sync.noConflicts")}</p>
        ) : (
          conflicts.map((c) => (
            <div className="sync-conflict" key={c.id} data-testid={`sync-conflict-${c.id}`}>
              <div className="sync-conflict-info">
                <code className="sync-conflict-path mono" title={c.rel_path}>
                  {c.rel_path}
                </code>
                <span className="sync-conflict-meta mono">
                  {t("sync.origin")}: {c.origin} · {fmtTime(c.created_at)}
                </span>
                <span className="sync-conflict-hashes mono">
                  {c.local_hash.slice(0, 8)} ↔ {c.remote_hash.slice(0, 8)}
                </span>
              </div>
              <div className="sync-conflict-actions">
                <button
                  className="btn"
                  onClick={() => void resolve(c.id, "mine")}
                  disabled={resolvingId !== null}
                  data-testid={`sync-resolve-mine-${c.id}`}
                >
                  {t("sync.mine")}
                </button>
                <button
                  className="btn"
                  onClick={() => void resolve(c.id, "theirs")}
                  disabled={resolvingId !== null}
                  data-testid={`sync-resolve-theirs-${c.id}`}
                >
                  {t("sync.theirs")}
                </button>
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
