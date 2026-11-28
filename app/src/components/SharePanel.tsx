import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../lib/i18n";
import { SyncPanel } from "./SyncPanel";
import {
  copyText,
  shareConnect,
  shareScan,
  shareStart,
  shareStop,
  type DiscoveredShare,
  type ShareInfo,
  type ShareMode,
} from "../lib/share";

/** Top-level dialog tabs: MCP sharing vs peer sync (contract v9). */
export type ShareTab = "share" | "sync";

interface Props {
  /** Open/close the dialog. */
  open: boolean;
  onClose: () => void;
  /** Active top-level tab (controlled: the header sync indicator opens "sync"). */
  tab: ShareTab;
  onTab: (tab: ShareTab) => void;
  /** Open sync conflicts (header poll) — badge on the Sync tab. */
  syncConflictsBadge?: number;
  /** Live share info (polled by App every 5 s; null = not shared). */
  info: ShareInfo | null;
  /** Re-poll share_status now (right after start/stop). */
  onRefresh: () => Promise<void>;
  /** Current workspace root (App state) — embedded into the local agent
   *  stdio config so the human does not have to hunt for the path. */
  workspaceRoot?: string | null;
}

/** Placeholder path of the MCP bridge binary: the UI has no way to know the
 *  real install location, so the shell's default folder is shown. */
const FC_MCP_EXE = "C:\\Program Files\\FriendlyCode\\fc-mcp.exe";

/** Which thing was copied last — drives the "Скопировано" flash. */
type Copied = "url" | "key" | "config" | "local" | "remote" | null;

/**
 * SharePanel — modal dialog (same shell style as AgentTalk): start/stop the
 * MCP share server (LAN / ngrok), show the URL + access code with copy
 * buttons, scan the LAN for a friend's share and connect to it, receiving a
 * ready-to-paste MCP client config.
 */
export function SharePanel({ open, onClose, tab, onTab, syncConflictsBadge, info, onRefresh, workspaceRoot }: Props) {
  const { t } = useI18n();
  // --- my share -------------------------------------------------------------
  const [mode, setMode] = useState<ShareMode>("lan");
  const [portText, setPortText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<Copied>(null);
  const copyTimer = useRef<number | null>(null);
  // --- connect to a friend ---------------------------------------------------
  const [scanning, setScanning] = useState(false);
  const [found, setFound] = useState<DiscoveredShare[] | null>(null);
  const [url, setUrl] = useState("");
  const [code, setCode] = useState("");
  const [connecting, setConnecting] = useState(false);
  const [connectError, setConnectError] = useState<string | null>(null);
  const [config, setConfig] = useState<string | null>(null);
  // --- ready agent configs ("how to connect an agent" section) --------------
  const [agentTab, setAgentTab] = useState<"local" | "remote">("local");

  // Reset the transient connect state each time the dialog opens.
  useEffect(() => {
    if (open) {
      setError(null);
      setConnectError(null);
      setConfig(null);
      setFound(null);
      setCopied(null);
    }
  }, [open]);

  useEffect(
    () => () => {
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  const flash = useCallback((what: Exclude<Copied, null>) => {
    setCopied(what);
    if (copyTimer.current) window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => setCopied(null), 1600);
  }, []);

  const doCopy = useCallback(
    async (what: Exclude<Copied, null>, text: string) => {
      if (await copyText(text)) flash(what);
    },
    [flash],
  );

  const start = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const port = portText.trim() ? Number(portText.trim()) : null;
      if (port !== null && (!Number.isFinite(port) || port <= 0 || port > 65535)) {
        setError(t("share.portTitle"));
        return;
      }
      await shareStart(mode, port);
      await onRefresh();
    } catch (e) {
      // Shell errors (port busy, ngrok missing) surface as a red line.
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }, [mode, portText, onRefresh, t]);

  const stop = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      await shareStop();
      await onRefresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }, [onRefresh]);

  const scan = useCallback(async () => {
    setScanning(true);
    setError(null);
    try {
      setFound(await shareScan());
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setFound([]);
    } finally {
      setScanning(false);
    }
  }, []);

  const connect = useCallback(async () => {
    setConnecting(true);
    setConnectError(null);
    setConfig(null);
    try {
      const r = await shareConnect(url, code);
      if (r.ok) setConfig(r.config);
      else setConnectError(r.error || t("share.doConnect"));
    } catch (e) {
      setConnectError(e instanceof Error ? e.message : String(e));
    } finally {
      setConnecting(false);
    }
  }, [url, code, t]);

  const running = info !== null;
  const shareUrl = info?.public_url ?? info?.url ?? "";

  // Ready-to-paste MCP configs for an agent: stdio (same PC) and streamable
  // HTTP (ngrok/LAN). Values come from the live share info when available;
  // placeholders keep the block useful before the share is started.
  const localConfig = useMemo(
    () =>
      JSON.stringify(
        {
          mcpServers: {
            friendlycode: {
              command: FC_MCP_EXE,
              args: ["--workspace", workspaceRoot || t("share.agent.wsPlaceholder")],
            },
          },
        },
        null,
        2,
      ),
    [workspaceRoot, t],
  );
  const remoteUrl = info
    ? info.public_url ??
      (info.host ? `http://${info.host}:${info.port}/mcp` : shareUrl)
    : t("share.agent.remotePlaceholder");
  const remoteConfig = useMemo(
    () =>
      JSON.stringify(
        {
          mcpServers: {
            friendlycode: {
              url: remoteUrl,
              headers: { Authorization: `Bearer ${info?.key ?? t("share.agent.codePlaceholder")}` },
            },
          },
        },
        null,
        2,
      ),
    [remoteUrl, info, t],
  );

  if (!open) return null;

  return (
    <div
      className="help-overlay"
      role="dialog"
      aria-modal="true"
      aria-label={t("share.title")}
      onClick={onClose}
      data-testid="share-overlay"
    >
      <div
        className="help-card talk-card share-card"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="talk-head">
          <h2>{t("share.title")}</h2>
          <button
            className="btn share-close"
            onClick={onClose}
            aria-label={t("help.close")}
            data-testid="share-close"
          >
            ✕
          </button>
        </div>
        {/* --- top-level tabs: sharing vs sync ------------------------------- */}
        <div className="share-segment" role="tablist" aria-label={t("share.tabs")}>
          <button
            className={`btn talk-tab${tab === "share" ? " talk-tab-active" : ""}`}
            role="tab"
            aria-selected={tab === "share"}
            onClick={() => onTab("share")}
            data-testid="share-tab-share"
          >
            {t("share.tab.share")}
          </button>
          <button
            className={`btn talk-tab${tab === "sync" ? " talk-tab-active" : ""}`}
            role="tab"
            aria-selected={tab === "sync"}
            onClick={() => onTab("sync")}
            data-testid="share-tab-sync"
          >
            {t("share.tab.sync")}
            {(syncConflictsBadge ?? 0) > 0 && (
              <span className="talk-badge" data-testid="share-tab-sync-badge">
                {syncConflictsBadge}
              </span>
            )}
          </button>
        </div>

        {tab === "sync" ? (
          <SyncPanel active={open} />
        ) : (
          <>
        <p className="hint">{t("share.subtitle")}</p>

        {/* --- mode segment -------------------------------------------------- */}
        <div className="share-segment" role="tablist" aria-label={t("share.title")}>
          <button
            className={`btn talk-tab${mode === "lan" ? " talk-tab-active" : ""}`}
            role="tab"
            aria-selected={mode === "lan"}
            title={t("share.modeTitle.lan")}
            onClick={() => setMode("lan")}
            data-testid="share-mode-lan"
          >
            {t("share.mode.lan")}
          </button>
          <button
            className={`btn talk-tab${mode === "ngrok" ? " talk-tab-active" : ""}`}
            role="tab"
            aria-selected={mode === "ngrok"}
            title={t("share.modeTitle.ngrok")}
            onClick={() => setMode("ngrok")}
            data-testid="share-mode-ngrok"
          >
            {t("share.mode.ngrok")}
          </button>
        </div>
        {mode === "ngrok" && <p className="hint share-ngrok">{t("share.ngrokHint")}</p>}

        {/* --- port + start/stop --------------------------------------------- */}
        <div className="share-row">
          <label className="share-port">
            <span>{t("share.port")}</span>
            <input
              className="talk-input mono"
              type="text"
              inputMode="numeric"
              placeholder={t("share.portPlaceholder")}
              value={portText}
              onChange={(e) => setPortText(e.target.value.replace(/[^\d]/g, ""))}
              disabled={running}
              title={t("share.portTitle")}
              data-testid="share-port"
            />
          </label>
          {!running ? (
            <button
              className="btn btn-primary"
              onClick={() => void start()}
              disabled={busy}
              data-testid="share-start"
            >
              {t("share.start")}
            </button>
          ) : (
            <button
              className="btn btn-danger"
              onClick={() => void stop()}
              disabled={busy}
              data-testid="share-stop"
            >
              {t("share.stop")}
            </button>
          )}
        </div>
        {error && (
          <div className="error share-error" data-testid="share-error">
            {error}
            {mode === "ngrok" ? ` — ${t("share.ngrokHint")}` : ""}
          </div>
        )}

        {/* --- live status ----------------------------------------------------- */}
        {running ? (
          <div className="share-status" data-testid="share-status">
            <div className="share-status-head">
              <span
                className={`share-dot ${info.mode === "ngrok" ? "ngrok" : "lan"}`}
                aria-hidden="true"
              />
              <span className="share-running">{t("share.running")}</span>
              <span className="share-mode-tag mono">{info.mode}</span>
              <span className="share-port-tag mono">:{info.port}</span>
            </div>
            <div className="share-url-row">
              <span className="share-label">{t("share.url")}</span>
              <code className="share-url mono" title={shareUrl}>
                {shareUrl}
              </code>
              <button
                className="btn"
                onClick={() => void doCopy("url", shareUrl)}
                data-testid="share-copy-url"
              >
                {copied === "url" ? t("share.copied") : t("share.copy")}
              </button>
            </div>
            <div className="share-key-row" title={t("share.keyTitle")}>
              <span className="share-label">{t("share.key")}</span>
              <code className="share-key mono" data-testid="share-key">
                {info.key}
              </code>
              <button
                className="btn"
                onClick={() => void doCopy("key", info.key)}
                data-testid="share-copy-key"
              >
                {copied === "key" ? t("share.copied") : t("share.copyKey")}
              </button>
            </div>
          </div>
        ) : (
          <p className="hint share-stopped">{t("share.stopped")}</p>
        )}

        {/* --- how to connect an agent ----------------------------------------- */}
        <div className="share-connect">
          <div className="share-section-title">{t("share.agent.title")}</div>
          <div className="share-segment" role="tablist" aria-label={t("share.agent.title")}>
            <button
              className={`btn talk-tab${agentTab === "local" ? " talk-tab-active" : ""}`}
              role="tab"
              aria-selected={agentTab === "local"}
              onClick={() => setAgentTab("local")}
              data-testid="share-agent-tab-local"
            >
              {t("share.agent.tabLocal")}
            </button>
            <button
              className={`btn talk-tab${agentTab === "remote" ? " talk-tab-active" : ""}`}
              role="tab"
              aria-selected={agentTab === "remote"}
              onClick={() => setAgentTab("remote")}
              data-testid="share-agent-tab-remote"
            >
              {t("share.agent.tabRemote")}
            </button>
          </div>
          {agentTab === "local" ? (
            <div className="share-config" data-testid="share-config-local">
              <div className="share-config-head">
                <span className="hint">{t("share.agent.exeNote")}</span>
                <button
                  className="btn"
                  onClick={() => void doCopy("local", localConfig)}
                  data-testid="share-copy-local"
                >
                  {copied === "local" ? t("share.copied") : t("share.copy")}
                </button>
              </div>
              <pre className="share-config-json mono">{localConfig}</pre>
            </div>
          ) : (
            <>
              {!running && <p className="hint">{t("share.agent.remoteOffline")}</p>}
              <div className="share-config" data-testid="share-config-remote">
                <div className="share-config-head">
                  <span className="hint mono">{remoteUrl}</span>
                  <button
                    className="btn"
                    onClick={() => void doCopy("remote", remoteConfig)}
                    data-testid="share-copy-remote"
                  >
                    {copied === "remote" ? t("share.copied") : t("share.copy")}
                  </button>
                </div>
                <pre className="share-config-json mono">{remoteConfig}</pre>
              </div>
            </>
          )}
          <p className="hint">{t("share.agent.hint")}</p>
        </div>

        {/* --- connect to a friend --------------------------------------------- */}
        <div className="share-connect">
          <div className="share-section-title">{t("share.connect")}</div>
          <div className="share-row">
            <button
              className="btn"
              onClick={() => void scan()}
              disabled={scanning}
              data-testid="share-scan"
            >
              {scanning ? t("share.scanning") : t("share.scan")}
            </button>
          </div>
          {found && (
            <div className="share-found" data-testid="share-found">
              {found.length === 0 ? (
                <p className="hint">{t("share.scanEmpty")}</p>
              ) : (
                found.map((s) => {
                  const u = `http://${s.host}:${s.port}/mcp`;
                  return (
                    <button
                      key={`${s.host}:${s.port}`}
                      className="share-found-item"
                      onClick={() => setUrl(u)}
                      title={u}
                    >
                      <span className="share-found-name">{s.name}</span>
                      <span className="mono share-found-url">{u}</span>
                      {s.key_required && (
                        <span className="talk-state">{t("share.keyRequired")}</span>
                      )}
                    </button>
                  );
                })
              )}
            </div>
          )}
          <label className="share-field">
            <span>{t("share.urlManual")}</span>
            <input
              className="talk-input mono"
              type="text"
              placeholder={t("share.urlPlaceholder")}
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              data-testid="share-url-input"
            />
          </label>
          <div className="share-row">
            <label className="share-field share-field-code">
              <span>{t("share.code")}</span>
              <input
                className="talk-input mono"
                type="text"
                maxLength={16}
                placeholder={t("share.codePlaceholder")}
                value={code}
                onChange={(e) => setCode(e.target.value)}
                data-testid="share-code-input"
              />
            </label>
            <button
              className="btn btn-primary"
              onClick={() => void connect()}
              disabled={connecting || !url.trim() || !code.trim()}
              data-testid="share-connect"
            >
              {connecting ? t("share.connecting") : t("share.doConnect")}
            </button>
          </div>
          {connectError && (
            <div className="error share-error" data-testid="share-connect-error">
              {connectError}
            </div>
          )}
          {config && (
            <div className="share-config" data-testid="share-config">
              <div className="share-config-head">
                <span className="share-section-title">{t("share.config")}</span>
                <button
                  className="btn"
                  onClick={() => void doCopy("config", config)}
                  data-testid="share-copy-config"
                >
                  {copied === "config" ? t("share.copied") : t("share.copyConfig")}
                </button>
              </div>
              <pre className="share-config-json mono">{config}</pre>
            </div>
          )}
        </div>
          </>
        )}
      </div>
    </div>
  );
}
