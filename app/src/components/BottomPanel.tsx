import type { IndexEvent } from "../types/contract";
import { useI18n, type TFn } from "../lib/i18n";

export interface TimedEvent {
  event: IndexEvent;
  at: number; // ms epoch, when the UI received it
}

interface Props {
  events: TimedEvent[];
}

function describe(e: IndexEvent, t: TFn): string {
  switch (e.type) {
    case "scan_started":
      return t("idx.scanStarted", { n: e.total_files });
    case "file_indexed":
      return t("idx.fileIndexed", { path: e.path, done: e.done, total: e.total });
    case "file_failed":
      return t("idx.fileFailed", { path: e.path, msg: e.error });
    case "index_finished":
      return t("idx.finished", {
        ok: e.indexed,
        failed: e.failed,
        ms: e.duration_ms,
      });
    case "index_cancelled":
      return t("idx.cancelled", { id: e.run_id });
  }
}

export function BottomPanel({ events }: Props) {
  const { t } = useI18n();
  return (
    <section className="panel bottom-panel" aria-label={t("idx.title")}>
      <div className="panel-title">{t("idx.title")}</div>
      <ul className="event-log">
        {events.map((te, i) => (
          <li key={i} className={`event event-${te.event.type}`}>
            <span className="event-time mono">
              {new Date(te.at).toLocaleTimeString()}
            </span>
            <span className="event-type mono">{te.event.type}</span>
            <span className="event-text">{describe(te.event, t)}</span>
          </li>
        ))}
        {events.length === 0 && <li className="hint">{t("idx.waiting")}</li>}
      </ul>
    </section>
  );
}
