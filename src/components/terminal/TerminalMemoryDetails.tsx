import { useI18n } from "../../i18n";
import type { SessionMemoryInfo } from "../../types/project";
import { formatBytes } from "../../utils/memoryFormat";

interface TerminalMemoryDetailsProps {
  memDetailsId: string;
  activeSessionMemory: SessionMemoryInfo;
  onOpenMemoryMonitor?: () => void;
  focusRingClass: string;
}

export function TerminalMemoryDetails({
  memDetailsId,
  activeSessionMemory,
  onOpenMemoryMonitor,
  focusRingClass,
}: TerminalMemoryDetailsProps) {
  const { m } = useI18n();

  return (
    <div
      id={memDetailsId}
      className="mt-2 rounded-lg border border-[var(--dp-border)] bg-[var(--dp-bg)]/90 px-3 py-2 text-[11px]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 pb-1.5">
        <div className="flex items-center gap-2">
          <span className="font-medium text-[var(--dp-fg)]">
            {m.terminal.memDetailsTitle}
          </span>
          {activeSessionMemory.rootPid && (
            <span className="rounded border border-[var(--dp-border)] bg-[var(--dp-surface)] px-1.5 py-px font-mono-dev text-[10px] text-[var(--dp-fg-muted)]">
              PID {activeSessionMemory.rootPid}
            </span>
          )}
        </div>
        {onOpenMemoryMonitor && (
          <button
            type="button"
            onClick={onOpenMemoryMonitor}
            className={`cursor-pointer rounded border border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--dp-info-text)] transition-opacity hover:opacity-90 ${focusRingClass}`}
          >
            {m.terminal.memOpenMonitor}
          </button>
        )}
      </div>
      <div className="max-h-36 divide-y divide-[var(--dp-border-subtle)] overflow-y-auto">
        {activeSessionMemory.processes.map((proc) => {
          const barPct =
            activeSessionMemory.rssBytes > 0
              ? Math.max(
                  2,
                  Math.min(
                    100,
                    (proc.rssBytes / activeSessionMemory.rssBytes) * 100
                  )
                )
              : 0;
          return (
            <div
              key={proc.pid}
              className="grid grid-cols-[minmax(0,1fr)_auto_auto_56px] items-center gap-3 py-1 font-mono-dev tabular-nums"
            >
              <div className="flex min-w-0 items-center gap-2">
                <span className="shrink-0 text-[10px] text-[var(--dp-fg-muted)]">
                  #{proc.pid}
                </span>
                <span className="truncate text-[var(--dp-fg-secondary)]">
                  {proc.name}
                </span>
              </div>
              <span className="text-[var(--dp-fg)]">
                {formatBytes(proc.rssBytes)}
              </span>
              <span className="hidden text-[10px] text-[var(--dp-fg-muted)] sm:inline">
                {m.terminal.memPrivate(formatBytes(proc.privateBytes))}
              </span>
              <div
                aria-hidden="true"
                className="h-1.5 w-14 overflow-hidden rounded-full bg-[var(--dp-surface)]"
              >
                <div
                  style={{ width: `${barPct}%` }}
                  className="h-full rounded-full bg-[var(--dp-accent)]"
                />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
