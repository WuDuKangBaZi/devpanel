import { createContext, useContext, useMemo } from "react";
import { invoke as rawInvoke } from "@tauri-apps/api/core";
import { localKey, scopedKey, scopedRecord } from "../utils/workspace";

export const Workspace = createContext("default");
const sessionCalls = new Set(["write_pty", "resize_pty", "get_pty_history", "clear_pty_history",
  "set_pty_subscription", "stop_project", "stop_all_project_commands"]);
const snapshots = new Set(["get_all_statuses", "get_detected_urls", "get_session_snapshots", "get_readiness"]);

export function useWorkspace() {
  const space = useContext(Workspace);
  return useMemo(() => {
    const scope = (id: string) => scopedKey(space, id);
    const local = (id: string) => localKey(space, id);
    // 配置文件和表单仍保留原始 ID，只有 PTY 边界和本地选择需要命名空间。
    async function invoke<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
      const params: Record<string, unknown> = { ...args, workspace: space };
      if (sessionCalls.has(command)) params.id = scope(String(args.id));
      if (command === "stop_sessions") params.sessionKeys = (args.sessionKeys as string[]).map(scope);
      if (args.requires) params.requires = Object.fromEntries(
        Object.entries(args.requires).map(([key, run]) => [scope(key), run]));
      if (command === "start_project") {
        params.context = { workspace: space, requires: params.requires, retryRevision: args.retryRevision };
        delete params.requires;
        delete params.retryRevision;
      }
      if (snapshots.has(command)) {
        return scopedRecord(space, await rawInvoke<Record<string, unknown>>(command, params)) as T;
      }
      return rawInvoke<T>(command, params);
    }
    return { space, invoke, scope, local };
  }, [space]);
}
