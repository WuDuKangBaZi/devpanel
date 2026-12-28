import {
  useCallback,
  useEffect,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";
import { dependencyPlan, runPlan, waitReady } from "../../utils/dependencyPlan";
import type { Readiness } from "../../types/project";
import type { RetryQueue } from "../../utils/retryQueue";
import { LaunchQueue } from "../../utils/launchQueue";
import { useWorkspace } from "../useWorkspace";
import type { Messages } from "../../i18n/zh-CN";
import type {
  LaunchBinding,
  ProjectConfig,
  ProjectStatus,
  PtyHistoryPayload,
  TerminalSize,
} from "../../types/project";
import {
  isActiveStatus,
  isStartableStatus,
  makeSessionKey,
  resolveBindingTargets,
} from "../../utils/projectCommands";
import {
  base64ToBytes,
  getErrorMessage,
  type LaunchTargetItem,
  type OutputChunk,
  type ToastMessage,
} from "./helpers";

interface UsePtyLifecycleParams {
  retries: RetryQueue;
  mRef: MutableRefObject<Messages>;
  defaultShellRef: MutableRefObject<string | undefined>;
  projectsRef: MutableRefObject<ProjectConfig[]>;
  statusesRef: MutableRefObject<Record<string, ProjectStatus>>;
  manualStopKeysRef: MutableRefObject<Set<string>>;
  getTerminalSize: (id: string) => TerminalSize;
  setStatuses: Dispatch<SetStateAction<Record<string, ProjectStatus>>>;
  setExitCodes: Dispatch<SetStateAction<Record<string, number | null>>>;
  setSelectedId: Dispatch<SetStateAction<string | null>>;
  setSelectedCommandByProject: Dispatch<
    SetStateAction<Record<string, string>>
  >;
  pushToast: (message: string, type?: ToastMessage["type"]) => void;
}

export function usePtyLifecycle({
  retries,
  mRef,
  defaultShellRef,
  projectsRef,
  statusesRef,
  manualStopKeysRef,
  getTerminalSize,
  setStatuses,
  setExitCodes,
  setSelectedId,
  setSelectedCommandByProject,
  pushToast,
}: UsePtyLifecycleParams) {
  const { invoke } = useWorkspace();
  const [queue] = useState(() => new LaunchQueue());
  const [dependencies] = useState(() => new Map<string, string[]>());
  const [plans] = useState(() => new Map<string, { keys: Set<string>; controller: AbortController }>());
  const cancel = useCallback((matches: (key: string) => boolean = () => true) => {
    for (const plan of plans.values()) {
      if ([...plan.keys].some(matches)) plan.controller.abort();
    }
    retries.cancel(matches);
    queue.cancel(matches);
  }, [queue, plans, retries]);
  const invalidate = useCallback((matches: (key: string) => boolean, bindings: Set<string>) => {
    for (const [id, plan] of plans) {
      if (!bindings.has(id) || [...plan.keys].some(matches)) plan.controller.abort();
    }
    for (const key of dependencies.keys()) if (matches(key)) dependencies.delete(key);
    queue.cancelWaiting(matches);
  }, [queue, plans, dependencies]);
  useEffect(() => () => cancel(), [cancel]);

  const reconcile = useCallback(async (keys: string[], fallback: Record<string, ProjectStatus>) => {
    const expected = statusesRef.current;
    const actual = await invoke<Record<string, ProjectStatus>>("get_all_statuses").catch(() => fallback);
    setStatuses(prev => {
      const next = { ...prev };
      for (const key of keys) {
        if (prev[key] !== expected[key]) continue;
        next[key] = actual[key] ?? "stopped";
        if (next[key] !== "stopping") manualStopKeysRef.current.delete(key);
      }
      return next;
    });
  }, [statusesRef, setStatuses, manualStopKeysRef]);

  const launchTargetsBatch = useCallback(
    async (targets: LaunchTargetItem[], selectFirst = true, delay?: number, restart = false, requires?: Record<string, number>, retryRevision?: number) => {
      if (retryRevision === undefined) {
        const selected = new Set(targets.filter(t => restart || !isActiveStatus(statusesRef.current[t.sessionKey])).map(t => t.sessionKey));
        retries.cancel(key => selected.has(key));
      }
      let select = selectFirst;
      return queue.run(targets,
        key => restart || isStartableStatus(statusesRef.current[key] ?? "stopped"),
        async (target, signal) => {
          const { projectId: id, commandId, sessionKey: key } = target;
          if (select) {
            select = false;
            setSelectedId(id);
            if (commandId) setSelectedCommandByProject(prev => ({ ...prev, [id]: commandId }));
          }
          if (requires) dependencies.set(key, Object.keys(requires));
          else dependencies.delete(key);
          const before = statusesRef.current;
          if (restart) manualStopKeysRef.current.add(key);
          else manualStopKeysRef.current.delete(key);
          setStatuses(prev => ({ ...prev, [key]: restart ? "stopping" : "starting" }));
          setExitCodes(prev => ({ ...prev, [key]: null }));
          const { cols, rows } = getTerminalSize(key);
          try {
            await invoke(restart ? "restart_project" : "start_project", {
              id, commandId, requires, retryRevision, defaultShell: defaultShellRef.current ?? null, cols, rows,
            });
            // 停止请求可能比后端启动任务更早到达。
            if (signal.aborted) {
              await invoke("stop_project", { id, commandId });
              await reconcile([key], before);
            }
          } catch (err) {
            await reconcile([key], before);
            if (!signal.aborted) pushToast(restart
              ? mRef.current.toasts.restartFailed(getErrorMessage(err))
              : mRef.current.toasts.startTargetFailed(target.label, getErrorMessage(err)));
            throw err;
          }
        }, delay);
    },
    [queue, retries, mRef, defaultShellRef, statusesRef, manualStopKeysRef, getTerminalSize,
      setStatuses, setExitCodes, setSelectedId, setSelectedCommandByProject, pushToast, reconcile]
  );

  const verifyChecks = useCallback((key: string, state?: Readiness) => {
    if (!state || !("health" in state)) return state;
    const [id, cmd] = key.split("::");
    const p = projectsRef.current.find(p => p.id === id);
    const c = p?.commands?.find(c => c.id === cmd);
    const desired = (c?.mode ?? p?.mode) === "launcher" ? null : c?.health ?? p?.health ?? null;
    if (JSON.stringify(desired) !== JSON.stringify(state.health)) {
      throw Error(mRef.current.terminal.configDriftNotice);
    }
    return state;
  }, [projectsRef, mRef]);

  const retryTarget = useCallback(async (target: LaunchTargetItem, revision: number) => {
    const deps = dependencies.get(target.sessionKey) ?? [];
    const required: Record<string, number> = {};
    if (deps.length) {
      const ready = await invoke<Record<string, Readiness>>("get_readiness");
      for (const key of deps) {
        if (verifyChecks(key, ready[key])?.phase !== "ready") throw Error(key + " · " + mRef.current.service.waiting);
        required[key] = ready[key].run;
      }
    }
    if (retries.get(target.sessionKey)?.phase !== "attempt") return;
    const result = await launchTargetsBatch([target], false, undefined, false, required, revision);
    if (result.failed) throw Error(mRef.current.service.failedStart);
  }, [dependencies, launchTargetsBatch, retries, mRef, invoke, verifyChecks]);

  const summarize = useCallback((name: string, result: Awaited<ReturnType<LaunchQueue["run"]>>) => {
    const { started, failed, skipped } = result;
    pushToast(`${name} · ${mRef.current.toasts.launchSummary(started, failed, skipped)}`,
      failed ? "error" : started ? "success" : "info");
  }, [mRef, pushToast]);

  const startBinding = useCallback(async (binding: LaunchBinding) => {
    const targets = resolveBindingTargets(binding, projectsRef.current).map(item => ({
      projectId: item.project.id, commandId: item.commandId, sessionKey: item.sessionKey, label: item.label,
    }));
    if (binding.dependencies) {
      if (plans.has(binding.id)) return;
      const t = mRef.current.service;
      const byKey = new Map(targets.map(item => [item.sessionKey, item]));
      const keys = new Set(byKey.keys());
      const controller = new AbortController();
      const { signal } = controller;
      const runs = new Map<string, number>();
      try {
        if (binding.targets.some(item => !resolveBindingTargets({ ...binding, targets: [item] }, projectsRef.current).length)) {
          throw Error(t.missing);
        }
        const graph = dependencyPlan([...keys], binding.dependencies);
        plans.set(binding.id, { keys, controller });
        const result = await runPlan(graph, async (key, deps) => {
          const item = byKey.get(key)!;
          const required = Object.fromEntries(deps.map(id => [id, runs.get(id)!]));
          const result = await launchTargetsBatch([item], false, undefined, false, required);
          if (result.failed || signal.aborted) throw Error();
          try {
            const run = await waitReady(
              async () => verifyChecks(key, (await invoke<Record<string, Readiness>>("get_readiness"))[key]),
              () => statusesRef.current[key] === "starting",
              signal, binding.waitMs ?? 60000, t
            );
            runs.set(key, run);
          } catch (error) {
            if (!signal.aborted) pushToast(item.label + " · " + getErrorMessage(error), "error");
            throw error;
          }
          return Boolean(result.started);
        }, !!binding.continueIndependent, signal);
        if (!signal.aborted) summarize(binding.name, result);
      } catch (error) {
        pushToast(binding.name + " · " + t.invalid + " · " + getErrorMessage(error), "error");
      } finally {
        plans.delete(binding.id);
      }
      return;
    }
    if (!targets.length) {
      pushToast(mRef.current.toasts.bindingEmpty(binding.name));
      return;
    }
    const delay = binding.sequential ? Math.max(0, binding.delayMs ?? 1000) : undefined;
    const result = await launchTargetsBatch(targets, true, delay);
    result.skipped += binding.targets.length - targets.length;
    summarize(binding.name, result);
  }, [mRef, projectsRef, pushToast, launchTargetsBatch, summarize, plans, statusesRef, verifyChecks]);

  const single = useCallback((id: string, requested?: string | null): LaunchTargetItem => {
    const project = projectsRef.current.find(p => p.id === id);
    const commandId = requested || project?.commands?.[0]?.id || null;
    return { projectId: id, commandId, sessionKey: makeSessionKey(id, commandId), label: project?.name ?? id };
  }, [projectsRef]);

  const startProject = useCallback(async (id: string, commandId?: string | null) => {
    await launchTargetsBatch([single(id, commandId)]);
  }, [single, launchTargetsBatch]);

  const restartProject = useCallback(async (id: string, commandId?: string | null) => {
    await launchTargetsBatch([single(id, commandId)], true, undefined, true);
  }, [single, launchTargetsBatch]);

  const stop = useCallback(async (
    matches: (key: string) => boolean, command: string, args?: Record<string, unknown>
  ) => {
    cancel(matches);
    const before = statusesRef.current;
    const keys = Object.keys(before).filter(key => matches(key) && isActiveStatus(before[key]));
    const next = { ...before };
    for (const key of keys) {
      manualStopKeysRef.current.add(key);
      next[key] = "stopping";
    }
    setStatuses(next);
    try {
      await invoke(command, args);
      await reconcile(keys, before);
      if (command === "stop_all_projects") {
        const stopped = keys.filter(k => !isActiveStatus(statusesRef.current[k])).length;
        pushToast(mRef.current.toasts.stoppedAllProcesses(stopped), "info");
      }
    } catch (err) {
      await reconcile(keys, before);
      pushToast(mRef.current.toasts.stopFailed(getErrorMessage(err)));
    }
  }, [cancel, statusesRef, manualStopKeysRef, setStatuses, reconcile, mRef, pushToast]);

  const stopProject = useCallback((id: string, commandId?: string | null) => {
    const target = single(id, commandId);
    return stop(key => key === target.sessionKey, "stop_project", { id, commandId: target.commandId });
  }, [stop, single]);

  const stopSessionKeysBatch = useCallback((sessionKeys: string[]) => {
    const keys = new Set(sessionKeys);
    return stop(key => keys.has(key), "stop_sessions", { sessionKeys: [...keys] });
  }, [stop]);

  const stopAllProjects = useCallback(() => stop(() => true, "stop_all_projects"), [stop]);

  const startAllCommands = useCallback(
    async (project: ProjectConfig) => {
      setSelectedId(project.id);
      const commands = project.commands ?? [];
      const targets =
        commands.length > 0
          ? commands.map((cmd) => ({
              projectId: project.id,
              commandId: cmd.id,
              sessionKey: makeSessionKey(project.id, cmd.id),
              label: cmd.name,
            }))
          : [
              {
                projectId: project.id,
                commandId: null,
                sessionKey: project.id,
                label: project.name,
              },
            ];

      summarize(project.name, await launchTargetsBatch(targets));
    },
    [setSelectedId, launchTargetsBatch, summarize]
  );

  const stopAllCommands = useCallback((id: string) =>
    stop(key => key === id || key.startsWith(`${id}::`), "stop_all_project_commands", { id }), [stop]);

  const stopBinding = useCallback(
    async (binding: LaunchBinding) => {
      const resolved = resolveBindingTargets(binding, projectsRef.current);
      await stopSessionKeysBatch(resolved.map((r) => r.sessionKey));
    },
    [projectsRef, stopSessionKeysBatch]
  );

  const startGroupProjects = useCallback(
    async (groupName: string) => {
      const groupProjects = projectsRef.current.filter(
        (p) => p.group?.trim() === groupName
      );
      const targets: LaunchTargetItem[] = groupProjects.flatMap((p) =>
        p.commands && p.commands.length > 0
          ? p.commands.map((cmd): LaunchTargetItem => ({
              projectId: p.id,
              commandId: cmd.id,
              sessionKey: makeSessionKey(p.id, cmd.id),
              label: `${p.name} · ${cmd.name}`,
            }))
          : [
              {
                projectId: p.id,
                commandId: null,
                sessionKey: p.id,
                label: p.name,
              },
            ]
      );
      summarize(groupName, await launchTargetsBatch(targets));
    },
    [projectsRef, launchTargetsBatch, summarize]
  );

  const stopGroupProjects = useCallback(
    async (groupName: string) => {
      const groupProjects = projectsRef.current.filter(
        (p) => p.group?.trim() === groupName
      );
      const keys = groupProjects.flatMap((p) =>
        p.commands && p.commands.length > 0
          ? p.commands.map((cmd) => makeSessionKey(p.id, cmd.id))
          : [p.id]
      );
      await stopSessionKeysBatch(keys);
    },
    [projectsRef, stopSessionKeysBatch]
  );

  const fetchHistory = useCallback(async (id: string, since: number): Promise<OutputChunk> => {
    const res = await invoke<PtyHistoryPayload>("get_pty_history", { id, since });
    return {
      bytes: base64ToBytes(res.data),
      seq: res.seq,
      marks: res.marks,
    };
  }, []);

  const clearHistory = useCallback((id: string) =>
    invoke<number>("clear_pty_history", { id }), []);

  return {
    cancel,
    invalidate,
    retryTarget,
    launchTargetsBatch,
    startBinding,
    stopBinding,
    startProject,
    stopProject,
    restartProject,
    stopSessionKeysBatch,
    stopAllProjects,
    startAllCommands,
    stopAllCommands,
    startGroupProjects,
    stopGroupProjects,
    fetchHistory,
    clearHistory,
  };
}
