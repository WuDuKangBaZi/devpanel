import { useI18n } from "../../i18n";
import type { ProjectStatus } from "../../types/project";

export const TERMINAL_FOCUS_RING =
  "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--dp-ring)] focus-visible:ring-offset-1 focus-visible:ring-offset-[var(--dp-sidebar)]";

export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (!text) return false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to execCommand fallback
  }
  try {
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.setAttribute("readonly", "");
    textarea.style.position = "fixed";
    textarea.style.left = "-9999px";
    textarea.style.top = "-9999px";
    textarea.style.opacity = "0";
    document.body.appendChild(textarea);
    textarea.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(textarea);
    return ok;
  } catch {
    return false;
  }
}

export function StatusBadge({
  status,
  exitCode,
}: {
  status: ProjectStatus;
  exitCode: number | null;
}) {
  const { m } = useI18n();
  const styles: Record<ProjectStatus, string> = {
    running:
      "border-[var(--dp-accent-border)] bg-[var(--dp-accent-soft)] text-[var(--dp-accent-text)]",
    starting:
      "border-[var(--dp-warning-border)] bg-[var(--dp-warning-soft)] text-[var(--dp-warning-text)]",
    stopping:
      "border-[var(--dp-warning-border)] bg-[var(--dp-warning-soft)] text-[var(--dp-warning-text)]",
    launched:
      "border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] text-[var(--dp-info-text)]",
    stopped:
      "border-[var(--dp-border)] bg-[var(--dp-surface)] text-[var(--dp-fg-secondary)]",
  };
  const dotStyles: Record<ProjectStatus, string> = {
    running: "bg-[var(--dp-accent)]",
    starting: "bg-[var(--dp-warning)] motion-safe:animate-pulse",
    stopping: "bg-[var(--dp-warning)] motion-safe:animate-pulse",
    launched: "bg-[var(--dp-info)]",
    stopped: "bg-[var(--dp-fg-muted)]",
  };
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium ${styles[status]}`}
    >
      <span
        aria-hidden="true"
        className={`h-1.5 w-1.5 rounded-full ${dotStyles[status]}`}
      />
      <span>{m.status.ofStatus(status)}</span>
      {(status === "stopped" || status === "launched") && exitCode !== null && (
        <span className="font-mono-dev text-[10px] tabular-nums text-[var(--dp-fg-muted)]">
          (exit {exitCode})
        </span>
      )}
    </span>
  );
}
