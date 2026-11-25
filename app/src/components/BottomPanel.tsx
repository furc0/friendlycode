import type { IndexEvent } from "../types/contract";

export interface TimedEvent {
  event: IndexEvent;
  at: number; // ms epoch, when the UI received it
}

interface Props {
  events: TimedEvent[];
}

function describe(e: IndexEvent): string {
  switch (e.type) {
    case "scan_started":
      return `scan started — ${e.total_files} files`;
    case "file_indexed":
      return `indexed ${e.path} (${e.done}/${e.total})`;
    case "file_failed":
      return `FAILED ${e.path}: ${e.error}`;
    case "index_finished":
      return `index finished — ${e.indexed} ok, ${e.failed} failed in ${e.duration_ms} ms`;
    case "index_cancelled":
      return `index cancelled (run ${e.run_id})`;
  }
}

export function BottomPanel({ events }: Props) {
  return (
    <section className="panel bottom-panel" aria-label="Indexing events">
      <div className="panel-title">Indexing</div>
      <ul className="event-log">
        {events.map((t, i) => (
          <li key={i} className={`event event-${t.event.type}`}>
            <span className="event-time mono">
              {new Date(t.at).toLocaleTimeString()}
            </span>
            <span className="event-type mono">{t.event.type}</span>
            <span className="event-text">{describe(t.event)}</span>
          </li>
        ))}
        {events.length === 0 && <li className="hint">waiting for events…</li>}
      </ul>
    </section>
  );
}
