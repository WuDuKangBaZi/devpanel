import { invoke } from "@tauri-apps/api/core";

function formatError(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "string") return err;
  try {
    return JSON.stringify(err);
  } catch {
    return String(err);
  }
}

export function logFrontendInfo(target: string, message: string): void {
  void invoke("log_frontend_event", {
    level: "INFO",
    target,
    message,
  }).catch(() => {});
}

export function logFrontendWarn(
  target: string,
  message: string,
  err?: unknown
): void {
  const full = err === undefined ? message : `${message}: ${formatError(err)}`;
  void invoke("log_frontend_event", {
    level: "WARN",
    target,
    message: full,
  }).catch(() => {});
}

export function logFrontendError(
  target: string,
  message: string,
  err?: unknown
): void {
  const full = err === undefined ? message : `${message}: ${formatError(err)}`;
  void invoke("log_frontend_event", {
    level: "ERROR",
    target,
    message: full,
  }).catch(() => {});
}
