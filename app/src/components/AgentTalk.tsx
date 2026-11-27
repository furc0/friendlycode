import { useCallback, useEffect, useMemo, useState } from "react";
import {
  CONTRACT_VERSION,
  type AgentMessage,
  type AgentThread,
  type AgentThreadDetail,
} from "../types/contract";
import { invoke } from "../lib/tauri";
import { useI18n } from "../lib/i18n";
import {
  activeClaims,
  agentColor,
  agentInitials,
  releaseClaim,
  seenSeconds,
  type PresenceState,
} from "../lib/presence";

interface Props {
  /** Open/close the dialog. */
  open: boolean;
  onClose: () => void;
  workspaceId: string | null;
  /** Thread to open right away (deep link ?thread=). */
  initialThreadId?: string | null;
  /** Node currently selected on the map — offered as the thread anchor. */
  anchorNodeId: string | null;
  anchorNodeName: string | null;
  /** Live agent presence (contract v6) polled by App for the whole app. */
  presence: PresenceState;
  /** Which dialog tab is shown (App switches it from the header badge). */
  tab: TalkTab;
  onTab: (tab: TalkTab) => void;
}

export type TalkTab = "threads" | "online";

/** Display name of the local human user (persisted across sessions). */
const AUTHOR_KEY = "fc.talk.author";

function shortTime(iso: string): string {
  // SQLite "YYYY-MM-DD HH:MM:SS" or ISO — show the date+time compactly.
  return iso.replace("T", " ").slice(5, 16);
}

export function AgentTalk({
  open,
  onClose,
  workspaceId,
  initialThreadId,
  anchorNodeId,
  anchorNodeName,
  presence,
  tab,
  onTab,
}: Props) {
  const { t } = useI18n();
  const [threads, setThreads] = useState<AgentThread[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // null = list view; otherwise the opened thread + transcript.
  const [detail, setDetail] = useState<AgentThreadDetail | null>(null);
  const [creating, setCreating] = useState(false);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [reply, setReply] = useState("");
  const [author, setAuthor] = useState(
    () => (typeof window !== "undefined" && localStorage.getItem(AUTHOR_KEY)) || "Human",
  );

  const refresh = useCallback(async () => {
    if (!workspaceId) return;
    setBusy(true);
    setError(null);
    try {
      const list = await invoke<AgentThread[]>("list_agent_threads", {
        query: { contract_version: CONTRACT_VERSION, workspace_id: workspaceId },
      });
      setThreads(list);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [workspaceId]);

  useEffect(() => {
    if (open) setCreating(false);
  }, [open]);

  const openThread = useCallback(async (id: string) => {
    setError(null);
    try {
      const d = await invoke<AgentThreadDetail | null>("get_agent_thread", {
        query: { contract_version: CONTRACT_VERSION, thread_id: id },
      });
      if (d) {
        setDetail(d);
        setReply("");
      }
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // Opening the dialog refreshes the list; a deep-linked thread opens too.
  useEffect(() => {
    if (!open) return;
    void refresh();
    if (initialThreadId) void openThread(initialThreadId);
  }, [open, refresh, openThread, initialThreadId]);

  const rememberAuthor = (name: string) => {
    setAuthor(name);
    try {
      localStorage.setItem(AUTHOR_KEY, name);
    } catch {
      /* private mode — ignore */
    }
  };

  const createThread = useCallback(async () => {
    if (!workspaceId || !title.trim() || !body.trim() || !author.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const th = await invoke<AgentThread>("create_agent_thread", {
        query: {
          contract_version: CONTRACT_VERSION,
          workspace_id: workspaceId,
          title: title.trim(),
          author: author.trim(),
          author_kind: "human",
          node_id: anchorNodeId,
          body: body.trim(),
        },
      });
      setTitle("");
      setBody("");
      setCreating(false);
      await refresh();
      void openThread(th.id);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [workspaceId, title, body, author, anchorNodeId, refresh, openThread]);

  const sendReply = useCallback(async () => {
    if (!detail || !reply.trim() || !author.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await invoke<AgentMessage>("post_agent_message", {
        query: {
          contract_version: CONTRACT_VERSION,
          thread_id: detail.thread.id,
          author: author.trim(),
          author_kind: "human",
          body: reply.trim(),
        },
      });
      setReply("");
      await openThread(detail.thread.id);
      await refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [detail, reply, author, openThread, refresh]);

  const setState = useCallback(
    async (state: "open" | "resolved") => {
      if (!detail) return;
      setError(null);
      try {
        await invoke<AgentThread>("set_agent_thread_state", {
          query: { contract_version: CONTRACT_VERSION, thread_id: detail.thread.id, state },
        });
        await openThread(detail.thread.id);
        await refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [detail, openThread, refresh],
  );

  const remove = useCallback(
    async (id: string) => {
      setError(null);
      try {
        await invoke<boolean>("delete_agent_thread", {
          query: { contract_version: CONTRACT_VERSION, thread_id: id },
        });
        setDetail(null);
        await refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [refresh],
  );

  const totalUnread = useMemo(
    () => threads.reduce((s, th) => s + th.unread, 0),
    [threads],
  );
  void totalUnread; // badge lives in App header; kept for future use

  /** Force-refresh presence when the online tab opens. */
  useEffect(() => {
    if (open && tab === "online") void presence.refresh();
    // Refresh only on tab/dialog changes, not on every presence tick.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, tab]);

  const release = useCallback(
    async (agent: string, path: string) => {
      if (!workspaceId) return;
      setError(null);
      try {
        await releaseClaim(workspaceId, agent, path);
        await presence.refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [workspaceId, presence],
  );

  if (!open) return null;

  return (
    <div
      className="help-overlay"
      role="dialog"
      aria-modal="true"
      aria-label={t("talk.title")}
      onClick={onClose}
      data-testid="talk-overlay"
    >
      <div className="help-card talk-card" onClick={(e) => e.stopPropagation()}>
        <div className="talk-head">
          <h2>{t("talk.title")}</h2>
          <div className="talk-tabs" role="tablist">
            <button
              className={`btn talk-tab${tab === "threads" ? " talk-tab-active" : ""}`}
              onClick={() => onTab("threads")}
              role="tab"
              aria-selected={tab === "threads"}
              data-testid="talk-tab-threads"
            >
              {t("talk.tab.threads")}
            </button>
            <button
              className={`btn talk-tab${tab === "online" ? " talk-tab-active" : ""}`}
              onClick={() => onTab("online")}
              role="tab"
              aria-selected={tab === "online"}
              data-testid="talk-tab-online"
            >
              {t("talk.tab.online")}
              {presence.onlineCount > 0 && (
                <span className="talk-badge" data-testid="online-count">
                  {presence.onlineCount}
                </span>
              )}
            </button>
          </div>
          {tab === "threads" && !detail && !creating && (
            <button
              className="btn btn-primary"
              onClick={() => setCreating(true)}
              disabled={!workspaceId}
              data-testid="talk-new"
            >
              {t("talk.new")}
            </button>
          )}
          {tab === "threads" && (detail || creating) && (
            <button
              className="btn"
              onClick={() => {
                setDetail(null);
                setCreating(false);
                void refresh();
              }}
              data-testid="talk-back"
            >
              {t("talk.back")}
            </button>
          )}
          <button className="btn" onClick={onClose} aria-label={t("help.close")}>
            ✕
          </button>
        </div>
        <p className="hint">
          {tab === "online" ? t("presence.subtitle") : t("talk.subtitle")}
        </p>
        {error && <div className="error">{t("talk.err", { msg: error })}</div>}

        {tab === "online" ? (
          <div className="presence-panel" data-testid="presence-panel">
            {presence.agents.length === 0 ? (
              <p className="hint" data-testid="presence-empty">
                {t("presence.empty")}
              </p>
            ) : (
              <ul className="presence-list">
                {presence.agents.map((a) => (
                  <li key={a.agent} className="presence-item" data-testid={`presence-${a.agent}`}>
                    <span
                      className="presence-avatar"
                      style={{ background: agentColor(a.agent) }}
                      aria-hidden="true"
                    >
                      {agentInitials(a.agent)}
                    </span>
                    <span className="presence-main">
                      <span className="presence-name">
                        {a.agent}
                        <span className={`presence-dot ${a.online ? "on" : "off"}`} aria-hidden="true" />
                        <span className="presence-status">
                          {t(
                            a.status === "editing"
                              ? "presence.status.editing"
                              : a.status === "asking"
                                ? "presence.status.asking"
                                : "presence.status.idle",
                          )}
                        </span>
                        {a.role && <span className="presence-role mono">{a.role}</span>}
                      </span>
                      <span className="presence-meta mono">
                        {t("presence.seen", { n: seenSeconds(a.last_seen_at) })}
                      </span>
                    </span>
                    <span className="presence-claims">
                      {activeClaims(a).map((c) => (
                        <span key={c.path} className="presence-claim mono">
                          {c.note ? <em title={c.note}>{c.path}</em> : c.path}
                          <button
                            className="btn presence-release"
                            onClick={() => void release(a.agent, c.path)}
                            disabled={!workspaceId}
                            title={t("presence.releaseTitle")}
                            data-testid={`release-${a.agent}-${c.path}`}
                          >
                            {t("presence.release")}
                          </button>
                        </span>
                      ))}
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        ) : creating ? (
          <div className="talk-create" data-testid="talk-create">
            <input
              className="talk-input"
              placeholder={t("talk.field.title")}
              value={title}
              maxLength={200}
              onChange={(e) => setTitle(e.target.value)}
              data-testid="talk-title"
              autoFocus
            />
            <div className="talk-row">
              <input
                className="talk-input talk-author"
                placeholder={t("talk.field.author")}
                value={author}
                onChange={(e) => rememberAuthor(e.target.value)}
                data-testid="talk-author"
              />
              {anchorNodeId && anchorNodeName && (
                <span className="talk-anchor" title={anchorNodeName}>
                  {t("talk.anchorSelected", { name: anchorNodeName })}
                </span>
              )}
            </div>
            <textarea
              className="talk-input talk-body"
              placeholder={t("talk.field.body")}
              rows={4}
              value={body}
              onChange={(e) => setBody(e.target.value)}
              data-testid="talk-body"
            />
            <button
              className="btn btn-primary"
              onClick={() => void createThread()}
              disabled={busy || !title.trim() || !body.trim() || !author.trim()}
              data-testid="talk-ask"
            >
              {t("talk.ask")}
            </button>
          </div>
        ) : detail ? (
          <div className="talk-thread" data-testid="talk-thread">
            <div className="talk-thread-head">
              <strong>{detail.thread.title}</strong>
              <span className={`talk-state ${detail.thread.state}`}>
                {detail.thread.state === "resolved"
                  ? t("talk.state.resolved")
                  : t("talk.state.open")}
              </span>
            </div>
            {detail.thread.node_id && (
              <div className="talk-anchor">
                {t("talk.anchor", { name: detail.thread.node_id.slice(0, 12) })}
              </div>
            )}
            <div className="talk-msgs">
              {detail.messages.map((m) => (
                <div key={m.id} className={`talk-msg kind-${m.author_kind}`}>
                  <div className="talk-msg-head">
                    <span className="talk-msg-author">{m.author}</span>
                    <span className="talk-msg-kind">
                      {m.author_kind === "human" ? t("talk.human") : t("talk.agent")}
                    </span>
                    <span className="talk-msg-time mono">{shortTime(m.created_at)}</span>
                  </div>
                  <div className="talk-msg-body">{m.body}</div>
                </div>
              ))}
            </div>
            <div className="talk-composer">
              <input
                className="talk-input talk-author"
                placeholder={t("talk.field.author")}
                value={author}
                onChange={(e) => rememberAuthor(e.target.value)}
                data-testid="talk-reply-author"
              />
              <input
                className="talk-input"
                placeholder={t("talk.replyPlaceholder")}
                value={reply}
                onChange={(e) => setReply(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void sendReply();
                  }
                }}
                data-testid="talk-reply-input"
              />
              <button
                className="btn btn-primary"
                onClick={() => void sendReply()}
                disabled={busy || !reply.trim()}
                data-testid="talk-reply-send"
              >
                {t("talk.reply")}
              </button>
            </div>
            <div className="talk-thread-actions">
              {detail.thread.state === "open" ? (
                <button className="btn" onClick={() => void setState("resolved")} data-testid="talk-resolve">
                  {t("talk.resolve")}
                </button>
              ) : (
                <button className="btn" onClick={() => void setState("open")} data-testid="talk-reopen">
                  {t("talk.reopen")}
                </button>
              )}
              <button
                className="btn btn-danger"
                onClick={() => void remove(detail.thread.id)}
                data-testid="talk-delete"
              >
                {t("talk.delete")}
              </button>
            </div>
          </div>
        ) : busy && threads.length === 0 ? (
          <p className="hint">…</p>
        ) : threads.length === 0 ? (
          <p className="hint">{t("talk.empty")}</p>
        ) : (
          <ul className="talk-list" data-testid="talk-list">
            {threads.map((th) => (
              <li key={th.id}>
                <button
                  className="talk-item"
                  onClick={() => void openThread(th.id)}
                  data-testid={`talk-item-${th.id}`}
                >
                  <span className="talk-item-title">{th.title}</span>
                  <span className={`talk-state ${th.state}`}>
                    {th.state === "resolved" ? t("talk.state.resolved") : t("talk.state.open")}
                  </span>
                  {th.unread > 0 && (
                    <span className="talk-badge" data-testid={`talk-unread-${th.id}`}>
                      {t("talk.unread", { n: th.unread })}
                    </span>
                  )}
                  <span className="talk-item-meta mono">
                    {th.author} · {shortTime(th.updated_at)}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

/** Unread counter for the header button (polled while the app is open). */
export function useTalkUnread(workspaceId: string | null): number {
  const [unread, setUnread] = useState(0);
  useEffect(() => {
    if (!workspaceId) {
      setUnread(0);
      return;
    }
    let cancelled = false;
    const poll = async () => {
      try {
        const list = await invoke<AgentThread[]>("list_agent_threads", {
          query: { contract_version: CONTRACT_VERSION, workspace_id: workspaceId },
        });
        if (!cancelled) setUnread(list.reduce((s, th) => s + th.unread, 0));
      } catch {
        if (!cancelled) setUnread(0);
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 5000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [workspaceId]);
  return unread;
}
