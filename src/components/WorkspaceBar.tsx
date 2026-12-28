import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Layers, Logs, Plus, Pencil } from "lucide-react";
import { useI18n } from "../i18n";

export interface Catalog { active: string; names: Record<string, string> }
export interface WorkspaceProps { catalog: Catalog; changed: (next: Catalog) => void }
const button = "inline-flex cursor-pointer items-center gap-1.5 rounded px-2 py-1.5 hover:bg-[var(--dp-surface-hover)] disabled:opacity-50";

export function WorkspaceBar({ catalog, changed, aggregate, toggle, counts }: WorkspaceProps & {
  aggregate: boolean; toggle: () => void; counts: Record<string, number>;
}) {
  const { m } = useI18n();
  const t = m.service;
  const [mode, setMode] = useState<"create" | "rename">();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function update(id?: string, name?: string) {
    setBusy(true);
    setError("");
    try {
      const result = await invoke<Catalog>("update_workspace", { id, name });
      setMode(undefined);
      changed(result);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  return <div className="border-b border-[var(--dp-border)] bg-[var(--dp-sidebar)] px-3 py-1 text-xs">
    <div className="flex flex-wrap items-center gap-1">
      <Layers size={14} className="text-[var(--dp-fg-muted)]"/>
      <select aria-label={t.workspace} title={t.switchHint} value={catalog.active} disabled={busy}
        onChange={e => void update(e.target.value)}
        className="max-w-56 rounded bg-[var(--dp-sidebar)] px-1 py-1 font-medium">
        {Object.entries(catalog.names).map(([id, name]) =>
          <option key={id} value={id}>{name || t.standard}{counts[id] ? " · " + counts[id] + " " + m.status.running : ""}</option>)}
      </select>
      <button className={button} title={t.create} onClick={() => { setMode("create"); setValue(""); }}><Plus size={14}/>{t.create}</button>
      <button className={button} aria-label={t.rename} title={t.rename} onClick={() => {
        setMode("rename"); setValue(catalog.names[catalog.active] || t.standard);
      }}><Pencil size={13}/></button>
      <span className="min-w-0 flex-1 truncate px-2 text-[11px] text-[var(--dp-fg-muted)]" title={t.switchHint}>{t.switchHint}</span>
      <button className={button + " text-[var(--dp-info-text)]"} aria-pressed={aggregate} onClick={toggle}>
        <Logs size={14}/>{aggregate ? t.terminal : t.aggregate}
      </button>
    </div>
    {mode && <form className="flex items-center gap-2 py-1" onSubmit={e => {
      e.preventDefault();
      void update(mode === "rename" ? catalog.active : undefined, value.trim());
    }}>
      <input autoFocus className="dp-input rounded border border-[var(--dp-border)] bg-[var(--dp-input-bg)] px-2 py-1"
        aria-label={t[mode]} placeholder={t[mode]} value={value} maxLength={40} onChange={e => setValue(e.target.value)}/>
      <button className={button} disabled={busy || !value.trim()}>{t[mode]}</button>
      <button type="button" className={button} onClick={() => { setMode(undefined); setError(""); }}>{m.common.cancel}</button>
    </form>}
    {error && <p role="alert">{error}</p>}
  </div>;
}
