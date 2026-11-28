import { useCallback, useEffect, useMemo, useState } from "react";
import {
  CONTRACT_VERSION,
  type AgentMessage,
  type AgentRequest,
  type AgentThread,
  type AgentThreadDetail,
} from "../types/contract";
import { invoke } from "../lib/tauri";
import { useI18n } from "../lib/i18n";
import {
  activeClaims,
  agentColor,
  agentInitials,
  answerRequest,
  askAgent,
  fulfillRequest,
  openInEditor,
  seenSeconds,
  withdrawRequest,
  type ActivityState,
  type PresenceState,
  type RequestsState,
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
  /** Activity journal (migration 0009) polled by App for the whole app. */
  activity: ActivityState;
  /** Live negotiation requests (contract v7) polled by App for the whole app. */
  requests: RequestsState;
  /** Which dialog tab is shown (App switches it from the header badge). */
  tab: TalkTab;
  onTab: (tab: TalkTab) => void;
}

export type TalkTab = "threads" | "online" | "requests";

/** Display name of the local human user (persisted across sessions). */
const AUTHOR_KEY = "fc.talk.author";

function shortTime(iso: string): string {
  // SQLite "YYYY-MM-DD HH:MM:SS" or ISO — show the date+time compactly.
  return iso.replace("T", " ").slice(5, 16);
}

/** datetime-local value (local time) -> SQLite UTC datetime for the core. */
function localToSqlUtc(v: string): string {
  const t = Date.parse(v);
  if (Number.isNaN(t)) return v;
  return new Date(t).toISOString().replace("T", " ").slice(0, 19);
}

export function AgentTalk({
  open,
  onClose,
  workspaceId,
  initialThreadId,
  anchorNodeId,
  anchorNodeName,
  presence,
  activity,
  requests,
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
  // "Спросить" dialog (contract v7): target agent + optional claim path.
  const [askTarget, setAskTarget] = useState<{ agent: string; path: string | null } | null>(
    null,
  );
  const [askSubject, setAskSubject] = useState("");
  const [askNote, setAskNote] = useState("");
  const [askPath, setAskPath] = useState("");
  // Inline wait_until picker: request id -> datetime-local value.
  const [waitFor, setWaitFor] = useState<string | null>(null);
  const [waitVal, setWaitVal] = useState("");
  // Activity journal: agent whose history is expanded (migration 0009).
  const [historyOpen, setHistoryOpen] = useState<string | null>(null);
  const [editorErr, setEditorErr] = useState<string | null>(null);

  const openFile = useCallback((path: string, line?: number | null) => {
    setEditorErr(null);
    void openInEditor(path, line).catch((e) => setEditorErr(String(e)));
  }, []);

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

  /** Force-refresh presence/requests when their tabs open. */
  useEffect(() => {
    if (open && tab === "online") void presence.refresh();
    if (open && tab === "requests") void requests.refresh();
    // Refresh only on tab/dialog changes, not on every poll tick.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, tab]);

  // --- Agent requests (contract v7) ---------------------------------------

  const openAsk = useCallback(
    (agent: string, path: string | null) => {
      setError(null);
      setAskTarget({ agent, path });
      setAskSubject(path ? t("requests.subjectAuto", { path }) : "");
      setAskNote("");
      setAskPath(path ?? "");
      // The compact dialog lives in the Requests tab — jump there.
      onTab("requests");
    },
    [onTab, t],
  );

  const sendAsk = useCallback(async () => {
    if (!workspaceId || !askTarget || !askSubject.trim() || !author.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await askAgent({
        workspaceId,
        from: author.trim(),
        to: askTarget.agent,
        subject: askSubject.trim(),
        path: askPath.trim() || null,
        note: askNote.trim() || null,
      });
      setAskTarget(null);
      await requests.refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [workspaceId, askTarget, askSubject, askNote, askPath, author, requests]);

  const answer = useCallback(
    async (req: AgentRequest, verdict: string, extra?: { limits?: string; waitUntil?: string; waitTask?: string }) => {
      if (!author.trim()) return;
      setError(null);
      try {
        await answerRequest({
          requestId: req.id,
          by: author.trim(),
          verdict,
          limits: extra?.limits ?? null,
          waitUntil: extra?.waitUntil ?? null,
          waitTask: extra?.waitTask ?? null,
        });
        setWaitFor(null);
        await requests.refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [author, requests],
  );

  const answerWithLimits = useCallback(
    (req: AgentRequest) => {
      const limits = window.prompt(t("requests.limitsPrompt"), req.limits ?? "");
      if (limits === null) return;
      void answer(req, "allow_with_limits", { limits: limits.trim() });
    },
    [t, answer],
  );

  const answerWaitDone = useCallback(
    (req: AgentRequest) => {
      const task = window.prompt(t("requests.waitDonePrompt"), "");
      if (task === null || !task.trim()) return;
      void answer(req, "wait_until_done", { waitTask: task.trim() });
    },
    [t, answer],
  );

  const fulfill = useCallback(
    async (req: AgentRequest) => {
      if (!author.trim()) return;
      setError(null);
      try {
        await fulfillRequest(req.id, author.trim());
        await requests.refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [author, requests],
  );

  const withdraw = useCallback(
    async (req: AgentRequest) => {
      if (!author.trim()) return;
      setError(null);
      try {
        await withdrawRequest(req.id, author.trim());
        await requests.refresh();
      } catch (e) {
        setError(String(e));
      }
    },
    [author, requests],
  );

  /** True when the name belongs to the local human user. */
  const isMe = useCallback(
    (name: string | null): boolean =>
      !!name && name.trim().toLowerCase() === author.trim().toLowerCase(),
    [author],
  );

  /** Pending first, then answered; newest first inside each group. */
  const orderedRequests = useMemo(() => {
    const rank = (r: AgentRequest) => (r.state === "pending" ? 0 : 1);
    return [...requests.requests].sort(
      (a, b) => rank(a) - rank(b) || (a.created_at < b.created_at ? 1 : -1),
    );
  }, [requests.requests]);

  const verdictLabel = useCallback(
    (v: string | null): string => (v ? t(`requests.verdict.${v}` as Parameters<typeof t>[0]) : ""),
    [t],
  );
  const stateLabel = useCallback(
    (s: string): string => t(`requests.state.${s}` as Parameters<typeof t>[0]),
    [t],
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
            <button
              className={`btn talk-tab${tab === "requests" ? " talk-tab-active" : ""}`}
              onClick={() => onTab("requests")}
              role="tab"
              aria-selected={tab === "requests"}
              data-testid="talk-tab-requests"
            >
              {t("talk.tab.requests")}
              {requests.pendingCount > 0 && (
                <span className="talk-badge" data-testid="requests-pending-count">
                  {requests.pendingCount}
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
          {tab === "online"
            ? t("presence.subtitle")
            : tab === "requests"
              ? t("requests.subtitle")
              : t("talk.subtitle")}
        </p>
        {error && <div className="error">{t("talk.err", { msg: error })}</div>}
        {editorErr && <div className="error">{editorErr}</div>}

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
                        {requests.pendingAgents.has(a.agent) && (
                          <span
                            className="presence-waiting"
                            title={t("requests.waiting", { agent: a.agent })}
                            data-testid={`waiting-${a.agent}`}
                          >
                            ⏳
                          </span>
                        )}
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
                      {(a.file || (activity.byAgent.get(a.agent)?.length ?? 0) > 0) && (
                        <span className="presence-where">
                          {a.file && (
                            <button
                              className="btn presence-file mono"
                              title={t("presence.openFile", { file: a.file, line: a.line ?? 1 })}
                              onClick={() => openFile(a.file!, a.line)}
                              data-testid={`file-${a.agent}`}
                            >
                              📍 {a.file}
                              {a.line ? `:${a.line}` : ""}
                              {a.symbol ? ` · ${a.symbol}` : ""}
                            </button>
                          )}
                          {(activity.byAgent.get(a.agent)?.length ?? 0) > 0 && (
                            <button
                              className="btn presence-history-toggle"
                              onClick={() =>
                                setHistoryOpen((cur) => (cur === a.agent ? null : a.agent))
                              }
                              data-testid={`history-${a.agent}`}
                              title={t("presence.historyTitle")}
                            >
                              {historyOpen === a.agent ? "▾" : "▸"} {t("presence.history")} (
                              {activity.byAgent.get(a.agent)!.length})
                            </button>
                          )}
                          {historyOpen === a.agent && (
                            <ul className="presence-history" data-testid={`history-list-${a.agent}`}>
                              {activity.byAgent.get(a.agent)!.slice(0, 12).map((e) => (
                                <li key={e.id} className="presence-history-item mono">
                                  <span className={`act-kind act-${e.action}`}>{e.action}</span>
                                  {e.path ? (
                                    <button
                                      className="presence-history-path"
                                      onClick={() => openFile(e.path!, e.line)}
                                      title={t("presence.openFile", { file: e.path, line: e.line ?? 1 })}
                                    >
                                      {e.path}
                                      {e.line ? `:${e.line}` : ""}
                                    </button>
                                  ) : null}
                                  {e.note ? <em className="presence-history-note">{e.note}</em> : null}
                                  <span className="presence-history-at">{shortTime(e.at)}</span>
                                </li>
                              ))}
                            </ul>
                          )}
                        </span>
                      )}
                    </span>
                    <span className="presence-claims">
                      {activeClaims(a).map((c) => (
                        <span key={c.path} className="presence-claim mono">
                          {c.note ? <em title={c.note}>{c.path}</em> : c.path}
                          <button
                            className="btn presence-ask"
                            onClick={() => openAsk(a.agent, c.path)}
                            disabled={!workspaceId}
                            title={t("requests.askTitle")}
                            data-testid={`ask-${a.agent}-${c.path}`}
                          >
                            {t("requests.ask")}
                          </button>
                        </span>
                      ))}
                      <button
                        className="btn presence-ask"
                        onClick={() => openAsk(a.agent, null)}
                        disabled={!workspaceId}
                        title={t("requests.askTitle")}
                        data-testid={`ask-${a.agent}`}
                      >
                        {t("requests.ask")}
                      </button>
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        ) : tab === "requests" ? (
          <div className="requests-panel" data-testid="requests-panel">
            {askTarget && (
              <div className="talk-create requests-ask" data-testid="requests-ask">
                <div className="requests-ask-head">
                  <span className="presence-avatar" style={{ background: agentColor(askTarget.agent) }} aria-hidden="true">
                    {agentInitials(askTarget.agent)}
                  </span>
                  <strong>{t("requests.askTo", { agent: askTarget.agent })}</strong>
                </div>
                <input
                  className="talk-input"
                  placeholder={t("requests.subjectPh")}
                  value={askSubject}
                  maxLength={200}
                  onChange={(e) => setAskSubject(e.target.value)}
                  data-testid="requests-ask-subject"
                  autoFocus
                />
                <div className="talk-row">
                  <input
                    className="talk-input"
                    placeholder={t("requests.pathPh")}
                    value={askPath}
                    onChange={(e) => setAskPath(e.target.value)}
                    data-testid="requests-ask-path"
                  />
                  <input
                    className="talk-input talk-author"
                    placeholder={t("talk.field.author")}
                    value={author}
                    onChange={(e) => rememberAuthor(e.target.value)}
                    data-testid="requests-ask-author"
                  />
                </div>
                <input
                  className="talk-input"
                  placeholder={t("requests.notePh")}
                  value={askNote}
                  maxLength={500}
                  onChange={(e) => setAskNote(e.target.value)}
                  data-testid="requests-ask-note"
                />
                <div className="talk-row">
                  <button
                    className="btn btn-primary"
                    onClick={() => void sendAsk()}
                    disabled={busy || !askSubject.trim() || !author.trim()}
                    data-testid="requests-ask-send"
                  >
                    {t("requests.send")}
                  </button>
                  <button className="btn" onClick={() => setAskTarget(null)} data-testid="requests-ask-cancel">
                    {t("requests.cancel")}
                  </button>
                </div>
              </div>
            )}
            {requests.requests.length === 0 && !askTarget ? (
              <p className="hint" data-testid="requests-empty">{t("requests.empty")}</p>
            ) : (
              <ul className="requests-list">
                {orderedRequests.map((r) => (
                  <li key={r.id} className={`request-item state-${r.state}`} data-testid={`request-${r.id}`}>
                    <div className="request-head">
                      <span className="request-fromto mono">
                        {t("requests.fromTo", { from: r.from_agent, to: r.to_agent ?? "*" })}
                      </span>
                      <span className={`request-state st-${r.state}`}>{stateLabel(r.state)}</span>
                      <span className="request-time mono">{shortTime(r.created_at)}</span>
                    </div>
                    <div className="request-subject">{r.subject}</div>
                    {r.path && <div className="request-path mono">{r.path}</div>}
                    {r.verdict && (
                      <div className="request-verdict">
                        <span className={`request-vd vd-${r.verdict}`}>{verdictLabel(r.verdict)}</span>
                        {r.limits && <em className="request-limits">{r.limits}</em>}
                        {r.wait_until && <em className="request-limits">{shortTime(r.wait_until)}</em>}
                        {r.wait_task && <em className="request-limits">{r.wait_task}</em>}
                        {r.answered_by && (
                          <span className="request-answered mono">
                            {t("requests.answeredBy", { name: r.answered_by })}
                          </span>
                        )}
                      </div>
                    )}
                    {r.thread_id && (
                      <button
                        className="btn request-thread"
                        onClick={() => {
                          onTab("threads");
                          void openThread(r.thread_id!);
                        }}
                        data-testid={`request-thread-${r.id}`}
                      >
                        {t("requests.thread")}
                      </button>
                    )}
                    {r.state === "pending" && r.to_agent && (
                      <div className="request-actions">
                        <button
                          className="btn btn-primary"
                          onClick={() => void answer(r, "allow")}
                          data-testid={`request-allow-${r.id}`}
                        >
                          {t("requests.allow")}
                        </button>
                        <button
                          className="btn btn-danger"
                          onClick={() => void answer(r, "deny")}
                          data-testid={`request-deny-${r.id}`}
                        >
                          {t("requests.deny")}
                        </button>
                        <button
                          className="btn"
                          onClick={() => answerWithLimits(r)}
                          data-testid={`request-limits-${r.id}`}
                        >
                          {t("requests.limits")}
                        </button>
                        {waitFor === r.id ? (
                          <span className="request-waitpick">
                            <input
                              type="datetime-local"
                              className="talk-input request-waitinput"
                              value={waitVal}
                              onChange={(e) => setWaitVal(e.target.value)}
                              data-testid={`request-waitinput-${r.id}`}
                            />
                            <button
                              className="btn btn-primary"
                              disabled={!waitVal}
                              onClick={() =>
                                void answer(r, "wait_until", { waitUntil: localToSqlUtc(waitVal) })
                              }
                              data-testid={`request-waitok-${r.id}`}
                            >
                              {t("requests.waitOk")}
                            </button>
                            <button className="btn" onClick={() => setWaitFor(null)}>
                              {t("requests.cancel")}
                            </button>
                          </span>
                        ) : (
                          <button
                            className="btn"
                            onClick={() => {
                              setWaitFor(r.id);
                              setWaitVal("");
                            }}
                            data-testid={`request-wait-${r.id}`}
                          >
                            {t("requests.waitUntil")}
                          </button>
                        )}
                        <button
                          className="btn"
                          onClick={() => answerWaitDone(r)}
                          data-testid={`request-waitdone-${r.id}`}
                        >
                          {t("requests.waitDone")}
                        </button>
                        {isMe(r.from_agent) && (
                          <button
                            className="btn btn-danger"
                            onClick={() => void withdraw(r)}
                            data-testid={`request-withdraw-${r.id}`}
                          >
                            {t("requests.withdraw")}
                          </button>
                        )}
                      </div>
                    )}
                    {r.state === "answered" &&
                      r.verdict === "wait_until_done" &&
                      isMe(r.answered_by) && (
                        <div className="request-actions">
                          <button
                            className="btn btn-primary"
                            onClick={() => void fulfill(r)}
                            data-testid={`request-fulfill-${r.id}`}
                          >
                            {t("requests.fulfill")}
                          </button>
                        </div>
                      )}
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
