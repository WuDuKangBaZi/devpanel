import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";
import type { useDevPanel } from "../hooks/useDevPanel";
import { attachStream } from "../utils/terminalStream";
import { LogBuffer } from "../utils/logBuffer";
import { makeSessionKey } from "../utils/projectCommands";

type Props = Pick<ReturnType<typeof useDevPanel>, "projects" | "subscribeOutput" | "fetchHistory"> & {
  visible: boolean; initial: string | null; open: (id: string, command?: string) => void;
};
const field = "rounded border border-[var(--dp-border)] bg-[var(--dp-input-bg)] px-2 py-1.5";

export function AggregateLogs({ projects, visible, initial, subscribeOutput, fetchHistory, open }: Props) {
  const t = useI18n().m.service;
  const sources = useMemo(() => new Map(projects.flatMap(p => (p.commands?.length ? p.commands : [undefined]).map(c =>
    [makeSessionKey(p.id, c?.id), { id: p.id, command: c?.id, label: c ? p.name + " · " + c.name : p.name }] as const))), [projects]);
  const [keys, setKeys] = useState(initial ? [initial] : []);
  const [buffer] = useState(() => new LogBuffer());
  const [rows, setRows] = useState(() => buffer.lines());
  const [paused, setPaused] = useState(false);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("");
  const [tail, setTail] = useState(true);
  const viewport = useRef<HTMLDivElement>(null);
  const cursors = useRef(new Map<string, { current: number }>());
  useEffect(() => {
    const selected = keys.filter(key => sources.has(key));
    for (const key of cursors.current.keys()) {
      if (!selected.includes(key)) {
        cursors.current.delete(key);
        buffer.remove(key);
      }
    }
    setFilter(prev => selected.includes(prev) ? prev : "");
    setRows(buffer.lines());
    if (!visible || paused) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = () => {
      if (!timer) timer = setTimeout(() => { timer = undefined; setRows(buffer.lines()); }, 100);
    };
    const close = selected.map(key => {
      const cursor = cursors.current.get(key) ?? { current: 0 };
      cursors.current.set(key, cursor);
      return attachStream(cursor, cb => subscribeOutput(key, cb), since => fetchHistory(key, since),
        (bytes, at) => { buffer.append(key, bytes, at); refresh(); },
        () => { buffer.remove(key); refresh(); }, true);
    });
    return () => { close.forEach(fn => fn()); clearTimeout(timer); };
  }, [sources, visible, keys, paused, subscribeOutput, fetchHistory, buffer]);
  useEffect(() => {
    const view = viewport.current;
    if (tail && view) view.scrollTop = view.scrollHeight;
  }, [rows, tail, query, filter]);
  const needle = query.toLowerCase();
  return <section className="flex min-h-0 min-w-0 flex-1 flex-col gap-2 bg-[var(--dp-bg)] p-3 text-xs">
    <div className="flex flex-wrap items-center gap-2">
      <input className={field + " min-w-28 flex-1"} value={query} onChange={e => setQuery(e.target.value)} placeholder={t.search}/>
      <select aria-label={t.sources} className={field} value={filter} onChange={e => setFilter(e.target.value)}>
        <option value="">{t.sources}</option>
        {keys.map(k => <option key={k} value={k}>{sources.get(k)?.label}</option>)}
      </select>
      <button className={field} onClick={() => setPaused(!paused)}>{paused ? t.resume : t.pause}</button>
      <label><input type="checkbox" checked={tail} onChange={e => setTail(e.target.checked)}/> {t.follow}</label>
    </div>
    <div className="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto">
      {[...sources].map(([key, item]) => <label className={field + " flex cursor-pointer items-center gap-1.5"} key={key}>
        <input type="checkbox" checked={keys.includes(key)} onChange={e => setKeys(e.target.checked ? [...keys,key] : keys.filter(k => k !== key))}/>
        {item.label}
      </label>)}
    </div>
    <p className="text-[11px] text-[var(--dp-fg-muted)]">{t.logPolicy} · {t.dropped} {buffer.dropped}</p>
    <div ref={viewport} className="min-h-0 flex-1 overflow-auto rounded-lg border border-[var(--dp-border)] p-2 font-mono-dev leading-5">
      {rows.map(row => {
        const item = sources.get(row.source);
        if (!item || (filter && row.source !== filter) || !row.text.toLowerCase().includes(needle)) return null;
        return <div key={row.order} className="flex items-start gap-2">
          <time className="shrink-0 text-[var(--dp-fg-muted)]">{new Date(row.at).toTimeString().slice(0,8)}.{String(row.at % 1000).padStart(3,"0")}</time>
          <button title={t.terminal} className="max-w-44 shrink-0 cursor-pointer truncate text-[var(--dp-info-text)] hover:underline"
            onClick={() => open(item.id, item.command)}>{item.label}</button>
          <span className="whitespace-pre-wrap break-all">{row.text}</span>
        </div>;
      })}
    </div>
  </section>;
}
