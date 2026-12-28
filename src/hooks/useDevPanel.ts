import { useCallback, useEffect, useRef, useState } from "react";
import { useWorkspace } from "./useWorkspace";
import { listen } from "@tauri-apps/api/event";
import { zhCN, type Messages } from "../i18n/zh-CN";
import type {
  ConfigPayload,
  LaunchBinding,
  ProjectConfig,
  ProjectStatus,
  PtyOutputEvent,
  PtyStatusEvent,
  PtyUrlEvent,
  SessionConfigSnapshot,
  TerminalSize,
} from "../types/project";
import { getProjectSessionKeys, makeSessionKey, resolveBindingTargets } from "../utils/projectCommands";
import {
  base64ToBytes,
  DEFAULT_SIZE,
  findSessionLabel,
  getErrorMessage,
  pruneRecordByProjectId,
  readStoredSelectedCommands,
  readStoredSelectedId,
  SELECTED_COMMANDS_KEY,
  SELECTED_PROJECT_KEY,
  type LaunchTargetItem,
  type OutputChunk,
  type OutputListener,
  type ToastMessage,
  type UseDevPanelOptions,
} from "./devPanel/helpers";
import { RetryQueue, type RetryState } from "../utils/retryQueue";
import { useConfigActions } from "./devPanel/useConfigActions";
import { usePtyLifecycle } from "./devPanel/usePtyLifecycle";
import { useToasts } from "./devPanel/useToasts";

export type { OutputChunk, ToastMessage, UseDevPanelOptions };

export function useDevPanel(options: UseDevPanelOptions = {}) {
  const { invoke, space, scope, local } = useWorkspace();
  const [projects, setProjects] = useState<ProjectConfig[]>([]);
  const [groups, setGroups] = useState<string[]>([]);
  const [bindings, setBindings] = useState<LaunchBinding[]>([]);
  const [configPath, setConfigPath] = useState<string>("");
  const revision = useRef(0);
  const [configError, setConfigError] = useState<string | null>(null);
  const [statuses, renderStatuses] = useState<Record<string, ProjectStatus>>({});
  const [exitCodes, setExitCodes] = useState<Record<string, number | null>>({});
  const [detectedUrls, setDetectedUrls] = useState<Record<string, string>>({});
  const [sessionSnapshots, setSessionSnapshots] = useState<
    Record<string, SessionConfigSnapshot>
  >({});
  const [selectedId, setSelectedId] = useState<string | null>(
    () => readStoredSelectedId(scope(SELECTED_PROJECT_KEY))
  );
  const [selectedCommandByProject, setSelectedCommandByProject] = useState<
    Record<string, string>
  >(() => readStoredSelectedCommands(scope(SELECTED_COMMANDS_KEY)));

  const { toasts, pushToast, dismissToast } = useToasts();

  const outputListenersRef = useRef<Map<string, Set<OutputListener>>>(new Map());
  const terminalSizesRef = useRef<Map<string, TerminalSize>>(new Map());
  const statusesRef = useRef<Record<string, ProjectStatus>>({});
  const setStatuses = useCallback((update: React.SetStateAction<Record<string, ProjectStatus>>) => {
    const next = typeof update === "function" ? update(statusesRef.current) : update;
    statusesRef.current = next;
    renderStatuses(next);
  }, []);
  const projectsRef = useRef<ProjectConfig[]>([]);
  projectsRef.current = projects;
  const defaultShellRef = useRef<string | undefined>(options.defaultShell);
  defaultShellRef.current = options.defaultShell;
  const notifyOnCrashRef = useRef<boolean>(options.notifyOnCrash ?? true);
  notifyOnCrashRef.current = options.notifyOnCrash ?? true;
  const mRef = useRef<Messages>(options.messages ?? zhCN);
  mRef.current = options.messages ?? zhCN;
  const manualStopKeysRef = useRef<Set<string>>(new Set());
  const [retryStates, setRetryStates] = useState<Record<string, RetryState>>({});
  const [retries] = useState(() => new RetryQueue(setRetryStates));
  const armed = useRef(new Set<string>());
  const readOnly = useRef(true);
  const autoStartedRef = useRef(options.startup === false);

  useEffect(() => {
    try {
      if (selectedId) {
        window.localStorage.setItem(scope(SELECTED_PROJECT_KEY), selectedId);
      } else {
        window.localStorage.removeItem(scope(SELECTED_PROJECT_KEY));
      }
    } catch {
      // Ignore storage errors
    }
  }, [selectedId]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        scope(SELECTED_COMMANDS_KEY),
        JSON.stringify(selectedCommandByProject)
      );
    } catch {
      // Ignore storage errors
    }
  }, [selectedCommandByProject]);

  const subscriptions = useRef(new Map<string, Promise<void>>());
  const setPtySubscription = useCallback((id: string, subscribed: boolean) => {
    const map = subscriptions.current;
    const task = (map.get(id) ?? Promise.resolve()).catch(() => {}).then(() =>
      invoke<void>("set_pty_subscription", { id, subscribed }));
    map.set(id, task);
    void task.catch(() => {}).finally(() => {
      if (!subscribed && map.get(id) === task) map.delete(id);
    });
    return task;
  }, []);

  const subscribeOutput = useCallback((id: string, cb: OutputListener) => {
    const map = outputListenersRef.current;
    let set = map.get(id);
    if (!set) {
      set = new Set();
      map.set(id, set);
    }
    const firstSubscriber = set.size === 0;
    set.add(cb);
    if (firstSubscriber) {
      setPtySubscription(id, true);
    }
    return () => {
      const current = map.get(id);
      if (!current) return;
      current.delete(cb);
      if (current.size === 0) {
        map.delete(id);
        setPtySubscription(id, false);
      }
    };
  }, [setPtySubscription]);

  const reportTerminalSize = useCallback(
    (id: string, size: TerminalSize) => {
      terminalSizesRef.current.set(id, size);
    },
    []
  );

  const getTerminalSize = useCallback((id: string): TerminalSize => {
    return terminalSizesRef.current.get(id) ?? DEFAULT_SIZE;
  }, []);

  const ptyLifecycle = usePtyLifecycle({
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
  });

  const bindingsRef = useRef<LaunchBinding[]>([]);
  const applyConfigPayload = useCallback((payload: ConfigPayload) => {
    if (payload.revision < revision.current) return;
    const unchanged = new Set<string>();
    for (const p of payload.projects) {
      const previous = projectsRef.current.find(item => item.id === p.id);
      if (!payload.error && previous && JSON.stringify(previous) === JSON.stringify(p)) {
        getProjectSessionKeys(p).forEach(key => unchanged.add(key));
      }
    }
    // 同 ID 导入、删除或更换命令后，旧进程不得按新配置自行拉起。
    const unchangedBindings = new Set(payload.bindings.filter(b => !payload.error &&
      bindingsRef.current.some(old => b.id === old.id && JSON.stringify(old) === JSON.stringify(b))).map(b => b.id));
    bindingsRef.current = payload.bindings;
    ptyLifecycle.invalidate(key => !unchanged.has(key), unchangedBindings);
    retries.cancel(key => !unchanged.has(key));
    for (const key of armed.current) if (!unchanged.has(key)) armed.current.delete(key);
    readOnly.current = !!payload.error;
    revision.current = payload.revision;
    projectsRef.current = payload.projects;
    setProjects(payload.projects);
    setGroups(payload.groups ?? []);
    setBindings(payload.bindings ?? []);
    setConfigPath(payload.configPath);
    setConfigError(payload.error ?? null);
    setSelectedId((prev) => {
      if (prev && payload.projects.some((p) => p.id === prev)) return prev;
      return payload.projects[0]?.id ?? null;
    });
    const validKeys = new Set(payload.projects.flatMap(getProjectSessionKeys));
    setSessionSnapshots((prev) => {
      let changed = false;
      const next: Record<string, SessionConfigSnapshot> = {};
      for (const [k, v] of Object.entries(prev)) {
        if (validKeys.has(k)) {
          next[k] = v;
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  const cleanupClientStateForProject = useCallback((projectId: string) => {
    const prefix = `${projectId}::`;
    for (const key of Array.from(terminalSizesRef.current.keys())) {
      if (key === projectId || key.startsWith(prefix)) {
        terminalSizesRef.current.delete(key);
      }
    }
    setStatuses((prev) => pruneRecordByProjectId(prev, projectId));
    setExitCodes((prev) => pruneRecordByProjectId(prev, projectId));
    setDetectedUrls((prev) => pruneRecordByProjectId(prev, projectId));
    setSessionSnapshots((prev) => pruneRecordByProjectId(prev, projectId));
    setSelectedCommandByProject((prev) => {
      if (!(projectId in prev)) return prev;
      const next = { ...prev };
      delete next[projectId];
      return next;
    });
  }, []);

  const readHistory = ptyLifecycle.fetchHistory;
  const fetchHistory = useCallback(async (id: string, since: number) => {
    // 等待订阅确认后再取快照，避免快速切换时出现空窗。
    try {
      await subscriptions.current.get(id);
    } catch {
      if (outputListenersRef.current.has(id)) await setPtySubscription(id, true);
    }
    return readHistory(id, since);
  }, [readHistory, setPtySubscription]);

  const configActions = useConfigActions({
    mRef,
    configPath,
    defaultShellRef,
    applyConfigPayload,
    cleanupClientStateForProject,
    setSelectedId,
    setSelectedCommandByProject,
    pushToast,
  });

  const { launchTargetsBatch, startBinding } = ptyLifecycle;

  useEffect(() => {
    let active = true;

    async function bootstrap() {
      try {
        const [cfg, initialStatuses, initialUrls, initialSnapshots] =
          await Promise.all([
            invoke<ConfigPayload>("get_config"),
            invoke<Record<string, ProjectStatus>>("get_all_statuses"),
            invoke<Record<string, string>>("get_detected_urls"),
            invoke<Record<string, SessionConfigSnapshot>>(
              "get_session_snapshots"
            ),
          ]);
        if (!active) return;

        applyConfigPayload(cfg);
        setStatuses(prev => ({ ...initialStatuses, ...prev }));
        setDetectedUrls(initialUrls);
        setSessionSnapshots(initialSnapshots);
        for (const [key, snapshot] of Object.entries(initialSnapshots)) {
          if (snapshot.mode === "service" && statusesRef.current[key] === "running") armed.current.add(key);
        }

        if (!autoStartedRef.current && !cfg.error && cfg.revision === revision.current) {
          autoStartedRef.current = true;
          const autoTargets: LaunchTargetItem[] = [];
          const seenKeys = new Set<string>();

          for (const p of cfg.projects) {
            if (p.commands && p.commands.length > 0) {
              for (const cmd of p.commands) {
                if (p.autoStart || cmd.autoStart) {
                  const sessionKey = makeSessionKey(p.id, cmd.id);
                  if (!seenKeys.has(sessionKey)) {
                    seenKeys.add(sessionKey);
                    autoTargets.push({
                      projectId: p.id,
                      commandId: cmd.id,
                      sessionKey,
                      label: `${p.name} · ${cmd.name}`,
                    });
                  }
                }
              }
            } else if (p.autoStart) {
              if (!seenKeys.has(p.id)) {
                seenKeys.add(p.id);
                autoTargets.push({
                  projectId: p.id,
                  commandId: null,
                  sessionKey: p.id,
                  label: p.name,
                });
              }
            }
          }

          // 同一启动项也出现在自启动依赖图时，必须服从图中的就绪门槛。
          const gated = new Set(cfg.bindings.filter(b => b.autoStart && b.dependencies)
            .flatMap(b => resolveBindingTargets(b, cfg.projects).map(t => t.sessionKey)));
          if (autoTargets.length) void launchTargetsBatch(autoTargets.filter(t => !gated.has(t.sessionKey)), false);

          for (const b of cfg.bindings ?? []) {
            if (b.autoStart) {
              if (b.dependencies) void startBinding(b);
              else {
                const targets = b.targets.filter(target => !gated.has(
                  resolveBindingTargets({ ...b, targets: [target] }, cfg.projects)[0]?.sessionKey));
                if (targets.length) void startBinding({ ...b, targets });
              }
            }
          }
        }
      } catch (err) {
        if (active) {
          pushToast(mRef.current.toasts.loadConfigFailed(getErrorMessage(err)));
        }
      }
    }

    const unlistenPromises = [
      listen<ConfigPayload>(space === "default" ? "config-updated" : "config-updated-" + space, (event) => {
        if (active) applyConfigPayload(event.payload);
      }),
      listen("app-shutdown", () => {
        if (!active) return;
        readOnly.current = true;
        armed.current.clear();
        ptyLifecycle.cancel();
      }),
      listen<PtyStatusEvent>("pty-status", (event) => {
        const id = local(event.payload.id);
        if (!active || id === null) return;
        const { status, exitCode, configSnapshot } = event.payload;
        setStatuses((prev) => ({ ...prev, [id]: status }));
        if (status === "running") {
          manualStopKeysRef.current.delete(id);
          setExitCodes((prev) => ({ ...prev, [id]: null }));
          if (configSnapshot?.mode === "service" && !readOnly.current) armed.current.add(id);
          else armed.current.delete(id);
          if (configSnapshot) {
            setSessionSnapshots((prev) => ({ ...prev, [id]: configSnapshot }));
          }
        } else if (status === "starting") {
          armed.current.delete(id);
          manualStopKeysRef.current.delete(id);
          setExitCodes((prev) => ({ ...prev, [id]: null }));
        } else if (status === "launched" || status === "stopping") {
          armed.current.delete(id);
          retries.cancel(key => key === id);
          if (status === "stopping") return;
          manualStopKeysRef.current.delete(id);
          setExitCodes((prev) => ({ ...prev, [id]: exitCode ?? 0 }));
          setSessionSnapshots((prev) => {
            if (!(id in prev)) return prev;
            const next = { ...prev };
            delete next[id];
            return next;
          });
        } else if (status === "stopped") {
          setExitCodes((prev) => ({ ...prev, [id]: exitCode ?? null }));
          setSessionSnapshots((prev) => {
            if (!(id in prev)) return prev;
            const next = { ...prev };
            delete next[id];
            return next;
          });
          const wasManual = manualStopKeysRef.current.delete(id);
          const eligible = armed.current.delete(id);
          if (eligible && !wasManual && !readOnly.current && exitCode != null && exitCode !== 0) {
            const [projectId, commandId] = id.split("::");
            const project = projectsRef.current.find(p => p.id === projectId);
            const command = project?.commands?.find(c => c.id === commandId);
            const policy = command?.retry ?? project?.retry;
            if (project && policy?.limit && (!commandId || command) && (command?.mode ?? project.mode) !== "launcher") {
              const target = { projectId, commandId: commandId ?? null, sessionKey: id, label: findSessionLabel(id, projectsRef.current) };
              retries.fail(id, policy, "exit " + exitCode, async () => {
                if (readOnly.current || statusesRef.current[id] !== "stopped") return;
                await ptyLifecycle.retryTarget(target, revision.current);
              });
            }
          } else if (eligible || wasManual) {
            retries.cancel(key => key === id);
          }
          if (
            !wasManual &&
            notifyOnCrashRef.current &&
            exitCode !== null &&
            exitCode !== undefined &&
            exitCode !== 0
          ) {
            pushToast(
              mRef.current.toasts.crashedExit(
                findSessionLabel(id, projectsRef.current),
                exitCode
              ),
              "error"
            );
          }
        }
      }),
      listen<PtyOutputEvent>("pty-output", (event) => {
        const id = local(event.payload.id);
        if (!active || id === null) return;
        const { data, seq } = event.payload;
        const listeners = outputListenersRef.current.get(id);
        if (!listeners || listeners.size === 0) return;
        const bytes = base64ToBytes(data);
        listeners.forEach((cb) => cb({ bytes, seq, at: event.payload.at }));
      }),
      listen<PtyUrlEvent>("pty-url-detected", (event) => {
        const id = local(event.payload.id);
        if (!active || id === null) return;
        const { url } = event.payload;
        setDetectedUrls((prev) => {
          if (!url) {
            if (!(id in prev)) return prev;
            const next = { ...prev };
            delete next[id];
            return next;
          }
          if (prev[id] === url) return prev;
          return { ...prev, [id]: url };
        });
      }),
    ];

    // 首次自启动前先注册状态监听，避免短命服务的退出事件早于订阅。
    void Promise.allSettled(unlistenPromises).then(() => { if (active) void bootstrap(); });
    return () => {
      active = false;
      unlistenPromises.forEach((p) => {
        p.then((unlisten) => unlisten()).catch(() => {});
      });
    };
  }, [applyConfigPayload, launchTargetsBatch, pushToast, startBinding]);

  const selectProject = useCallback(
    (projectId: string, commandId?: string | null) => {
      setSelectedId(projectId);
      if (commandId) {
        setSelectedCommandByProject((prev) => ({
          ...prev,
          [projectId]: commandId,
        }));
      }
    },
    []
  );

  return {
    projects,
    groups,
    bindings,
    configPath,
    configError,
    configRevision: revision.current,
    retryStates,
    applyConfigPayload,
    statuses,
    exitCodes,
    detectedUrls,
    sessionSnapshots,
    selectedId,
    selectedCommandByProject,
    setSelectedId,
    selectProject,
    toasts,
    pushToast,
    dismissToast,
    setPtySubscription,
    subscribeOutput,
    reportTerminalSize,
    startProject: ptyLifecycle.startProject,
    stopProject: ptyLifecycle.stopProject,
    restartProject: ptyLifecycle.restartProject,
    stopAllProjects: ptyLifecycle.stopAllProjects,
    startAllCommands: ptyLifecycle.startAllCommands,
    stopAllCommands: ptyLifecycle.stopAllCommands,
    startBinding: ptyLifecycle.startBinding,
    stopBinding: ptyLifecycle.stopBinding,
    startGroupProjects: ptyLifecycle.startGroupProjects,
    stopGroupProjects: ptyLifecycle.stopGroupProjects,
    saveProject: configActions.saveProject,
    deleteProject: configActions.deleteProject,
    createGroup: configActions.createGroup,
    renameGroup: configActions.renameGroup,
    deleteGroup: configActions.deleteGroup,
    saveBinding: configActions.saveBinding,
    deleteBinding: configActions.deleteBinding,
    reorderProjects: configActions.reorderProjects,
    reorderGroups: configActions.reorderGroups,
    reorderBindings: configActions.reorderBindings,
    exportConfigFile: configActions.exportConfigFile,
    previewImportConfig: configActions.previewImportConfig,
    applyImportConfig: configActions.applyImportConfig,
    importConfigFile: configActions.importConfigFile,
    exportLogFile: configActions.exportLogFile,
    openDirectory: configActions.openDirectory,
    openInEditor: configActions.openInEditor,
    openInExternalTerminal: configActions.openInExternalTerminal,
    openUrl: configActions.openUrl,
    openConfigFolder: configActions.openConfigFolder,
    openLogsFolder: configActions.openLogsFolder,
    fetchHistory,
    clearHistory: ptyLifecycle.clearHistory,
  };
}
