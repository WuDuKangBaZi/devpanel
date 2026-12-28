import { useEffect, useRef, useState } from "react";
import { useWorkspace } from "../hooks/useWorkspace";
import { useI18n } from "../i18n";
import type { SessionConfigSnapshot, RetryPolicy, HealthCheck, ProjectConfig, ProjectStatus, Readiness } from "../types/project";
import { findSessionLabel } from "../hooks/devPanel/helpers";
import { makeSessionKey } from "../utils/projectCommands";

const input = "dp-input min-w-0 rounded border border-[var(--dp-border)] bg-[var(--dp-input-bg)] px-2 py-1";
export function HealthFields({ value, change }: { value?: HealthCheck; change: (v?: HealthCheck) => void }) {
  const t = useI18n().m.service;
  const fields: (keyof HealthCheck)[] = ["tcp", "http", "keyword", "timeoutMs", "intervalMs"];
  if (value?.http) fields.splice(2, 0, "path", "status", "contains");
  return <div className="space-y-2 rounded-lg border border-[var(--dp-border)] p-2.5 text-xs">
    <label className="flex items-center gap-2">
      <input type="checkbox" checked={!!value} onChange={e => change(e.target.checked ? { timeoutMs: 30000, intervalMs: 500 } : undefined)} />
      {t.health}
    </label>
    {value && <>
      <div className="grid grid-cols-2 gap-2">
        {fields.map(k => {
          const text = ["path","keyword","contains"].includes(k);
          return <label className="grid gap-1 text-[var(--dp-fg-secondary)]" key={k}>
            {t[k]}
            <input className={input} type={text ? "text" : "number"} value={value[k] ?? ""}
              placeholder={k === "path" ? "/" : k === "status" ? "200" : undefined}
              onChange={e => change({ ...value, [k]: !e.target.value ? undefined : text ? e.target.value : Number(e.target.value) })}/>
          </label>;
        })}
      </div>
      <p className="text-[11px] text-[var(--dp-fg-muted)]">{t.conditions}</p>
    </>}
  </div>;
}

export function RetryFields({ value, change, child = false }: {
  value?: RetryPolicy; change: (value?: RetryPolicy) => void; child?: boolean;
}) {
  const t = useI18n().m.service;
  return <div className="space-y-2 rounded-lg border border-[var(--dp-border)] p-2.5 text-xs">
    <label className="flex items-center justify-between gap-2">{t.retry}
      <select className={input} value={value?.limit ? "on" : child && !value ? "inherit" : "off"} onChange={e => {
        const v = e.target.value;
        change(v === "on" ? { limit: 3, delayMs: 1000 } : v === "off" && child ? { limit: 0, delayMs: 1000 } : undefined);
      }}>
        {child && <option value="inherit">{t.inherited}</option>}
        <option value="off">{t.disabled}</option>
        <option value="on">{t.enabled}</option>
      </select>
    </label>
    {!!value?.limit && <>
      <div className="grid grid-cols-2 gap-2">
        {(["limit", "delayMs"] as const).map(key => <label key={key} className="grid gap-1">
          {key === "limit" ? t.limit : t.delay}
          <input type="number" className={input} min={key === "limit" ? 1 : 250} max={key === "limit" ? 20 : 60000}
            value={value[key]} onChange={e => change({ ...value, [key]: Number(e.target.value) })}/>
        </label>)}
      </div>
      <p className="text-[11px] text-[var(--dp-fg-muted)]">{t.retryHint}</p>
    </>}
  </div>;
}

interface PortReport { port: number; occupied: boolean; pid?: number; name?: string; sessionKey?: string }

export function ServiceTools({ snapshot, project, projects, commandId, status, exitCode, url, visible }: {
  snapshot?: SessionConfigSnapshot; project: ProjectConfig; projects: ProjectConfig[]; commandId: string | null;
  status?: ProjectStatus; exitCode?: number | null; url?: string; visible: boolean;
}) {
  const t = useI18n().m.service;
  const { invoke, local } = useWorkspace();
  const key = makeSessionKey(project.id, commandId);
  const command = project.commands?.find(c => c.id === commandId);
  const health = (snapshot?.mode ?? command?.mode ?? project.mode) !== "launcher"
    && (snapshot && "health" in snapshot ? snapshot.health : command?.health ?? project.health);
  const portMatch = (command?.url || project.url || url)?.match(/^https?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):(\d+)/i);
  const suggested = (health && (health.tcp || health.http)) || portMatch?.[1] || "";
  const [port, setPort] = useState<string>();
  const [report, setReport] = useState<PortReport>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [state, setState] = useState<Readiness>();
  const request = useRef(0);
  const chosen = Number(port ?? suggested);
  useEffect(() => {
    request.current++;
    setReport(undefined);
    setBusy(false);
    setError(false);
  }, [chosen, status]);
  useEffect(() => {
    setState(undefined);
    if (!visible || !health || status !== "running") return;
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const current = (await invoke<Record<string, Readiness>>("get_readiness"))[key];
        if (closed || (current && snapshot?.run && snapshot.run !== current.run)) return;
        setState(current);
        if (current && current.phase !== "waiting") return;
      } catch {
        if (!closed) setState({ run: 0, phase: "waiting", reason: t.error });
      }
      if (!closed) timer = setTimeout(refresh, 400);
    }
    void refresh();
    return () => { closed = true; clearTimeout(timer); };
  }, [key, status, health, visible, t]);
  const check = async () => {
    const token = ++request.current;
    setBusy(true);
    setError(false);
    try {
      const result = await invoke<PortReport>("diagnose_port", { port: chosen });
      if (token === request.current) setReport(result);
    } catch {
      if (token === request.current) { setReport(undefined); setError(true); }
    } finally {
      if (token === request.current) setBusy(false);
    }
  };
  return <div className="flex flex-wrap items-center gap-2 text-[11px] text-[var(--dp-fg-secondary)]">
    {health && status === "running" && <span role="status" className={state?.phase === "ready" ? "text-[var(--dp-success-text)]" : "text-[var(--dp-warning-text)]"}>
      {t[state?.phase ?? "waiting"]} {state?.reason}
    </span>}
    {health && status === "starting" && t.waiting}
    {health && status === "stopped" && exitCode != null && t.exited}
    <input type="number" min={1} max={65535} className={input + " w-24"} value={port ?? suggested}
      aria-label={t.port} placeholder={t.port} onChange={e => setPort(e.target.value)}/>
    <button className="cursor-pointer text-[var(--dp-info-text)] disabled:opacity-50" disabled={busy || !Number.isInteger(chosen) || chosen < 1 || chosen > 65535}
      onClick={() => void check()}>{busy ? "…" : report ? t.recheck : t.diagnose}</button>
    {error && t.error}
    {report && <span role="status">{report.port} · {report.occupied ?
      [t.busy, report.pid && "PID " + report.pid, report.name || t.unknown, report.sessionKey && (local(report.sessionKey) === null ? report.sessionKey : findSessionLabel(local(report.sessionKey)!, projects))].filter(Boolean).join(" · ") : t.free}</span>}
  </div>;
}
