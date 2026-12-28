import type { Messages } from "../../i18n/zh-CN";
import type { ProjectConfig, TerminalSize } from "../../types/project";

export interface ToastMessage {
  id: number;
  type: "error" | "info" | "success";
  message: string;
}

export interface OutputChunk {
  at?: number;
  marks?: [number, number][];
  bytes: Uint8Array;
  seq: number;
}

export type OutputListener = (chunk: OutputChunk) => void;

export interface LaunchTargetItem {
  projectId: string;
  commandId: string | null;
  sessionKey: string;
  label: string;
}

export interface UseDevPanelOptions {
  startup?: boolean;
  defaultShell?: string;
  notifyOnCrash?: boolean;
  messages?: Messages;
}

export const DEFAULT_SIZE: TerminalSize = { cols: 120, rows: 32 };
export const SELECTED_PROJECT_KEY = "devpanel-selected-project";
export const SELECTED_COMMANDS_KEY = "devpanel-selected-commands";

export function readStoredSelectedId(key = SELECTED_PROJECT_KEY): string | null {
  try {
    return window.localStorage.getItem(key) || null;
  } catch {
    return null;
  }
}

export function readStoredSelectedCommands(key = SELECTED_COMMANDS_KEY): Record<string, string> {
  try {
    const raw = window.localStorage.getItem(key);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

export function base64ToBytes(base64: string): Uint8Array {
  if (!base64) return new Uint8Array(0);
  const fromBase64 = (
    Uint8Array as unknown as { fromBase64?: (s: string) => Uint8Array }
  ).fromBase64;
  if (typeof fromBase64 === "function") {
    return fromBase64(base64);
  }
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function getErrorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}

export function findSessionLabel(
  sessionKey: string,
  projects: ProjectConfig[]
): string {
  const sepIdx = sessionKey.indexOf("::");
  if (sepIdx > 0) {
    const projectId = sessionKey.slice(0, sepIdx);
    const commandId = sessionKey.slice(sepIdx + 2);
    const project = projects.find((p) => p.id === projectId);
    const cmd = project?.commands?.find((c) => c.id === commandId);
    if (project && cmd) return `${project.name} · ${cmd.name}`;
    if (project) return project.name;
  }
  return projects.find((p) => p.id === sessionKey)?.name ?? sessionKey;
}

export function pruneRecordByProjectId<T>(
  record: Record<string, T>,
  projectId: string
): Record<string, T> {
  const prefix = `${projectId}::`;
  let changed = false;
  const next: Record<string, T> = {};
  for (const [k, v] of Object.entries(record)) {
    if (k === projectId || k.startsWith(prefix)) {
      changed = true;
    } else {
      next[k] = v;
    }
  }
  return changed ? next : record;
}
