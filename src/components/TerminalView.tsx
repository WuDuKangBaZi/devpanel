import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import type { ITheme } from "@xterm/xterm";
import type { SearchAddon } from "@xterm/addon-search";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  Code2,
  Copy,
  Download,
  Eraser,
  ExternalLink,
  FolderOpen,
  MemoryStick,
  PanelRightClose,
  Play,
  RotateCw,
  Search,
  Square,
  Terminal as TerminalIcon,
  TerminalSquare,
} from "lucide-react";
import { recentTerminals } from "../utils/terminalStream";
import type { OutputChunk } from "../hooks/useDevPanel";
import type { AppSettings } from "../hooks/useSettings";
import { useI18n } from "../i18n";
import type {
  ProjectConfig,
  ProjectStatus,
  SessionConfigSnapshot,
  SessionMemoryInfo,
  TerminalSize,
} from "../types/project";
import {
  buildMiniSparklinePoints,
  formatBytes,
  formatBytesCompact,
  formatMemoryShare,
  getProjectTotalMemoryBytes,
} from "../utils/memoryFormat";
import {
  formatClickShortcut,
  formatShortcut,
  type PlatformId,
} from "../utils/platform";
import {
  countRunningCommands,
  getProjectSessionKeys,
  hasSessionConfigDrifted,
  isActiveStatus,
  isMultiCommandProject,
  isStartableStatus,
  makeSessionKey,
  resolveCommandCwd,
  resolveRunMode,
  resolveSessionOpenUrl,
} from "../utils/projectCommands";
import {
  ProjectTerminalPane,
  SEARCH_DECORATIONS,
} from "./terminal/ProjectTerminalPane";
import {
  copyTextToClipboard,
  StatusBadge,
  TERMINAL_FOCUS_RING,
} from "./terminal/StatusBadge";
import { ServiceTools } from "./ServiceTools";
import { TerminalMemoryDetails } from "./terminal/TerminalMemoryDetails";
import { TerminalSearchBar } from "./terminal/TerminalSearchBar";

interface TerminalViewProps {
  projects: ProjectConfig[];
  selectedProject: ProjectConfig | null;
  selectedCommandId: string | null;
  statuses: Record<string, ProjectStatus>;
  exitCodes: Record<string, number | null>;
  detectedUrls: Record<string, string>;
  sessionSnapshots?: Record<string, SessionConfigSnapshot>;
  sessionMemoryMap?: Record<string, SessionMemoryInfo>;
  sessionHistoryMap?: Record<string, number[]>;
  sessionPeakMap?: Record<string, number>;
  systemTotalMemoryBytes?: number;
  terminalTheme: ITheme;
  settings: AppSettings;
  platform: PlatformId;
  isVisible: boolean;
  searchTrigger?: number;
  onCollapseLog: () => void;
  onOpenMemoryMonitor?: () => void;
  subscribeOutput: (id: string, cb: (chunk: OutputChunk) => void) => () => void;
  fetchHistory: (id: string, since: number) => Promise<OutputChunk>;
  reportTerminalSize: (id: string, size: TerminalSize) => void;
  onSelectCommand: (id: string, commandId: string) => void;
  onStart: (id: string, commandId?: string | null) => void;
  onStop: (id: string, commandId?: string | null) => void;
  onRestart: (id: string, commandId?: string | null) => void;
  onStartAll: (project: ProjectConfig) => void;
  onStopAll: (projectId: string) => void;
  onOpenDir: (cwd: string) => void;
  onOpenInEditor: (cwd: string) => void;
  onOpenInExternalTerminal: (cwd: string, shell?: string) => void;
  onOpenUrl: (url: string) => void;
  onExportLog: (defaultName: string, content: string) => void;
  onClearHistory: (id: string) => Promise<number>;
  onNotify?: (message: string, type?: "info" | "success" | "error") => void;
}

const FOCUS_RING = TERMINAL_FOCUS_RING;

export function TerminalView({
  projects,
  selectedProject,
  selectedCommandId,
  statuses,
  exitCodes,
  detectedUrls,
  sessionSnapshots,
  sessionMemoryMap,
  sessionHistoryMap,
  sessionPeakMap,
  systemTotalMemoryBytes = 0,
  terminalTheme,
  settings,
  platform,
  isVisible,
  searchTrigger = 0,
  onCollapseLog,
  onOpenMemoryMonitor,
  subscribeOutput,
  fetchHistory,
  reportTerminalSize,
  onSelectCommand,
  onStart,
  onStop,
  onRestart,
  onStartAll,
  onStopAll,
  onOpenDir,
  onOpenInEditor,
  onOpenInExternalTerminal,
  onOpenUrl,
  onExportLog,
  onClearHistory,
  onNotify,
}: TerminalViewProps) {
  const { m, locale } = useI18n();
  const [mountedIds, setMountedIds] = useState<string[]>([]);
  const [sizesById, setSizesById] = useState<Record<string, TerminalSize>>({});
  const [copiedCwd, setCopiedCwd] = useState(false);
  const [memDetailsOpen, setMemDetailsOpen] = useState(false);
  const memDetailsId = useId();

  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchCaseSensitive, setSearchCaseSensitive] = useState(false);
  const [searchRegex, setSearchRegex] = useState(false);
  const [searchMatchInfo, setSearchMatchInfo] = useState<{
    index: number;
    count: number;
  } | null>(null);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const clearHandlersRef = useRef<Map<string, () => void>>(new Map());
  const searchAddonsRef = useRef<Map<string, SearchAddon>>(new Map());
  const exportHandlersRef = useRef<Map<string, () => string>>(new Map());
  const focusHandlersRef = useRef<Map<string, () => void>>(new Map());
  const tabRefs = useRef<Map<string, HTMLButtonElement>>(new Map());

  const handleSizeMeasured = useCallback((id: string, size: TerminalSize) => {
    setSizesById((prev) => {
      const curr = prev[id];
      if (curr && curr.cols === size.cols && curr.rows === size.rows) {
        return prev;
      }
      return { ...prev, [id]: size };
    });
  }, []);

  const registerClearHandler = useMemo(
    () => (id: string, fn: (() => void) | null) => {
      if (fn) {
        clearHandlersRef.current.set(id, fn);
      } else {
        clearHandlersRef.current.delete(id);
      }
    },
    []
  );

  const registerSearchAddon = useMemo(
    () => (id: string, addon: SearchAddon | null) => {
      if (addon) {
        searchAddonsRef.current.set(id, addon);
      } else {
        searchAddonsRef.current.delete(id);
      }
    },
    []
  );

  const registerExportHandler = useMemo(
    () => (id: string, fn: (() => string) | null) => {
      if (fn) {
        exportHandlersRef.current.set(id, fn);
      } else {
        exportHandlersRef.current.delete(id);
      }
    },
    []
  );

  const registerFocusHandler = useMemo(
    () => (id: string, fn: (() => void) | null) => {
      if (fn) {
        focusHandlersRef.current.set(id, fn);
      } else {
        focusHandlersRef.current.delete(id);
      }
    },
    []
  );

  const isMulti = selectedProject
    ? isMultiCommandProject(selectedProject)
    : false;
  const projectCommands = selectedProject?.commands ?? [];
  const activeCommand = useMemo(() => {
    if (!selectedProject || !isMulti) return null;
    return (
      projectCommands.find((c) => c.id === selectedCommandId) ??
      projectCommands[0] ??
      null
    );
  }, [selectedProject, isMulti, projectCommands, selectedCommandId]);

  const activeSessionKey = useMemo(() => {
    if (!selectedProject) return null;
    return activeCommand
      ? makeSessionKey(selectedProject.id, activeCommand.id)
      : selectedProject.id;
  }, [selectedProject, activeCommand]);

  useEffect(() => {
    const valid = new Set(projects.flatMap(getProjectSessionKeys));
    setMountedIds(prev => recentTerminals(prev, valid, isVisible ? activeSessionKey : null));
  }, [projects, activeSessionKey, isVisible]);

  useEffect(() => {
    setCopiedCwd(false);
    setSearchMatchInfo(null);
  }, [activeSessionKey]);

  const openSearchBar = useCallback(() => {
    setSearchOpen(true);
    requestAnimationFrame(() => {
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    });
  }, []);

  useEffect(() => {
    if (searchTrigger > 0 && isVisible && activeSessionKey) {
      openSearchBar();
    }
  }, [searchTrigger, isVisible, activeSessionKey, openSearchBar]);

  const closeSearchBar = useCallback(() => {
    setSearchOpen(false);
    setSearchMatchInfo(null);
    if (activeSessionKey) {
      searchAddonsRef.current.get(activeSessionKey)?.clearDecorations();
      focusHandlersRef.current.get(activeSessionKey)?.();
    }
  }, [activeSessionKey]);

  useEffect(() => {
    if (!searchOpen || !activeSessionKey) return;
    const addon = searchAddonsRef.current.get(activeSessionKey);
    if (!addon) return;

    const disposable = addon.onDidChangeResults((ev) => {
      setSearchMatchInfo({ index: ev.resultIndex, count: ev.resultCount });
    });

    if (searchQuery) {
      addon.findNext(searchQuery, {
        caseSensitive: searchCaseSensitive,
        regex: searchRegex,
        incremental: true,
        decorations: SEARCH_DECORATIONS,
      });
    } else {
      addon.clearDecorations();
      setSearchMatchInfo(null);
    }

    return () => {
      disposable.dispose();
    };
  }, [
    searchOpen,
    activeSessionKey,
    searchQuery,
    searchCaseSensitive,
    searchRegex,
  ]);

  const runSearchStep = useCallback(
    (direction: "next" | "prev") => {
      if (!activeSessionKey || !searchQuery) return;
      const addon = searchAddonsRef.current.get(activeSessionKey);
      if (!addon) return;
      const opts = {
        caseSensitive: searchCaseSensitive,
        regex: searchRegex,
        decorations: SEARCH_DECORATIONS,
      };
      if (direction === "next") {
        addon.findNext(searchQuery, opts);
      } else {
        addon.findPrevious(searchQuery, opts);
      }
    },
    [activeSessionKey, searchQuery, searchCaseSensitive, searchRegex]
  );

  useEffect(() => {
    if (!activeCommand) return;
    const el = tabRefs.current.get(activeCommand.id);
    el?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeCommand?.id, selectedProject?.id]);

  const handleExportCurrent = useCallback(() => {
    if (!selectedProject || !activeSessionKey) return;
    const getter = exportHandlersRef.current.get(activeSessionKey);
    const content = getter ? getter() : "";
    const fileStem = activeCommand
      ? `${selectedProject.id}-${activeCommand.id}`
      : selectedProject.id;
    onExportLog(`${fileStem}.log`, content);
  }, [selectedProject, activeCommand, activeSessionKey, onExportLog]);

  const activeSessionStatus: ProjectStatus = activeSessionKey
    ? (statuses[activeSessionKey] ?? "stopped")
    : "stopped";

  useEffect(() => {
    setMemDetailsOpen(false);
  }, [activeSessionKey]);

  useEffect(() => {
    if (!isActiveStatus(activeSessionStatus)) {
      setMemDetailsOpen(false);
    }
  }, [activeSessionStatus]);

  if (!selectedProject || !activeSessionKey) {
    return (
      <main
        style={{
          backgroundColor:
            terminalTheme.background ?? "var(--dp-terminal-bg)",
        }}
        className="flex flex-1 flex-col items-center justify-center px-6 text-center"
      >
        <div className="flex h-12 w-12 items-center justify-center rounded-xl border border-[var(--dp-border)] bg-[var(--dp-sidebar)] text-[var(--dp-fg-muted)]">
          <TerminalSquare className="h-6 w-6" aria-hidden="true" />
        </div>
        <h2 className="mt-3 text-sm font-medium text-[var(--dp-fg)]">
          {m.terminal.noProjectTitle}
        </h2>
        <p className="mt-1 text-xs text-[var(--dp-fg-muted)]">
          {m.terminal.noProjectHint}
        </p>
      </main>
    );
  }

  const activeCommandId = activeCommand?.id ?? null;
  const activeCwd = activeCommand
    ? resolveCommandCwd(selectedProject.cwd, activeCommand.cwd)
    : selectedProject.cwd;
  const activeShell =
    activeCommand?.shell?.trim() ||
    selectedProject.shell?.trim() ||
    settings.defaultShell;
  const configuredUrl =
    activeCommand?.url?.trim() || selectedProject.url?.trim() || undefined;
  const liveDetectedUrl = detectedUrls[activeSessionKey];
  const activeUrl = resolveSessionOpenUrl(configuredUrl, liveDetectedUrl);
  const activeCmdText = activeCommand
    ? activeCommand.command
    : selectedProject.command;

  const status: ProjectStatus = activeSessionStatus;
  const activeMode = resolveRunMode(selectedProject, activeCommand);
  const currentConfigSnapshot: SessionConfigSnapshot = {
    command: activeCmdText,
    cwd: activeCwd,
    shell: activeCommand?.shell ?? selectedProject.shell ?? null,
    env: activeCommand
      ? { ...(selectedProject.env ?? {}), ...(activeCommand.env ?? {}) }
      : { ...(selectedProject.env ?? {}) },
    health: activeCommand?.health ?? selectedProject.health,
    mode: activeMode,
  };
  const runningSnapshot = sessionSnapshots?.[activeSessionKey];
  const configDrifted =
    status === "running" &&
    hasSessionConfigDrifted(runningSnapshot, currentConfigSnapshot);
  const exitCode = exitCodes[activeSessionKey] ?? null;
  const isTransitioning = status === "starting" || status === "stopping";
  const activeSize = sizesById[activeSessionKey];
  const runningCmdCount = isMulti
    ? countRunningCommands(selectedProject, statuses)
    : 0;

  const activeSessionMemory = sessionMemoryMap?.[activeSessionKey] ?? null;
  const activeSessionHistory = sessionHistoryMap?.[activeSessionKey] ?? [];
  const activeSessionPeak =
    sessionPeakMap?.[activeSessionKey] ?? activeSessionMemory?.rssBytes ?? 0;
  const projectTotalMemoryBytes = sessionMemoryMap
    ? getProjectTotalMemoryBytes(selectedProject, sessionMemoryMap)
    : 0;
  const activeSharePct =
    systemTotalMemoryBytes > 0 && activeSessionMemory
      ? (activeSessionMemory.rssBytes / systemTotalMemoryBytes) * 100
      : 0;
  const miniSparklinePoints = buildMiniSparklinePoints(
    activeSessionHistory,
    36,
    12,
    1.5
  );
  const sessionLoadTone =
    activeSharePct >= 45
      ? "border-[var(--dp-danger-border)] bg-[var(--dp-danger-soft)] text-[var(--dp-danger-text)]"
      : activeSharePct >= 25
        ? "border-[var(--dp-warning-border)] bg-[var(--dp-warning-soft)] text-[var(--dp-warning-text)]"
        : "border-[var(--dp-border)] bg-[var(--dp-surface)] text-[var(--dp-fg-secondary)] hover:border-[var(--dp-border-strong)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)]";

  const handleCopyCwd = async () => {
    const ok = await copyTextToClipboard(activeCwd);
    if (ok) {
      setCopiedCwd(true);
      window.setTimeout(() => setCopiedCwd(false), 1600);
    }
  };

  const handleTabKeyDown = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    index: number
  ) => {
    if (projectCommands.length === 0) return;
    let nextIdx: number | null = null;
    if (event.key === "ArrowRight") {
      nextIdx = (index + 1) % projectCommands.length;
    } else if (event.key === "ArrowLeft") {
      nextIdx = (index - 1 + projectCommands.length) % projectCommands.length;
    } else if (event.key === "Home") {
      nextIdx = 0;
    } else if (event.key === "End") {
      nextIdx = projectCommands.length - 1;
    }
    if (nextIdx === null) return;
    event.preventDefault();
    const targetCmd = projectCommands[nextIdx];
    onSelectCommand(selectedProject.id, targetCmd.id);
    tabRefs.current.get(targetCmd.id)?.focus();
  };

  const ptyBg = terminalTheme.background ?? "var(--dp-terminal-bg)";
  const ptyFg = terminalTheme.foreground ?? "var(--dp-fg)";

  return (
    <main className="flex min-w-0 flex-1 flex-col bg-[var(--dp-terminal-bg)]">
      <div className="border-b border-[var(--dp-border)] bg-[var(--dp-sidebar)] px-4 py-1.5">
        <ServiceTools key={JSON.stringify([activeSessionKey, runningSnapshot?.run])} snapshot={runningSnapshot} project={selectedProject} projects={projects}
          commandId={activeCommandId} status={status} exitCode={exitCode} visible={isVisible}
          url={detectedUrls[activeSessionKey!]}/>
      </div>
      {/* Top Toolbar */}
      <header className="border-b border-[var(--dp-border)] bg-[var(--dp-sidebar)] px-4 py-2.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 items-center gap-2.5">
            <h2 className="truncate text-sm font-semibold text-[var(--dp-fg)]">
              {selectedProject.name}
            </h2>
            {activeCommand && (
              <span className="truncate rounded border border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--dp-info-text)]">
                {activeCommand.name}
              </span>
            )}
            <StatusBadge status={status} exitCode={exitCode} />
            {activeMode === "launcher" && (
              <span className="shrink-0 rounded border border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--dp-info-text)]">
                {m.terminal.modeLauncherBadge}
              </span>
            )}
            {isActiveStatus(status) && (
              <button
                type="button"
                aria-expanded={memDetailsOpen}
                aria-controls={memDetailsId}
                aria-label={m.terminal.memDetailsToggleAria}
                onClick={() => setMemDetailsOpen((prev) => !prev)}
                title={
                  activeSessionMemory
                    ? m.terminal.memoryBadgeTitle(
                        formatBytes(activeSessionMemory.rssBytes),
                        formatBytes(activeSessionMemory.privateBytes),
                        activeSessionMemory.processCount
                      )
                    : m.terminal.memMeasuring
                }
                className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full border px-2 py-0.5 font-mono-dev text-[11px] font-medium tabular-nums transition-colors ${sessionLoadTone} ${FOCUS_RING}`}
              >
                <MemoryStick
                  className={`h-3 w-3 shrink-0 ${
                    activeSharePct < 25 ? "text-[var(--dp-accent)]" : ""
                  }`}
                  aria-hidden="true"
                />
                <span>
                  {activeSessionMemory && activeSessionMemory.rssBytes > 0
                    ? formatBytesCompact(activeSessionMemory.rssBytes)
                    : m.terminal.memMeasuring}
                </span>
                {miniSparklinePoints && activeSessionMemory && (
                  <svg
                    width="36"
                    height="12"
                    viewBox="0 0 36 12"
                    role="img"
                    aria-label={m.terminal.memSparklineAria(
                      formatBytes(activeSessionMemory.rssBytes),
                      formatBytes(activeSessionPeak)
                    )}
                    className="hidden shrink-0 sm:block"
                  >
                    <polyline
                      fill="none"
                      stroke={
                        activeSharePct >= 45
                          ? "var(--dp-danger)"
                          : activeSharePct >= 25
                            ? "var(--dp-warning)"
                            : "var(--dp-accent)"
                      }
                      strokeWidth="1.4"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      points={miniSparklinePoints}
                    />
                  </svg>
                )}
                {activeSessionMemory && activeSessionMemory.processCount > 1 && (
                  <span className="text-[10px] opacity-80">
                    · {activeSessionMemory.processCount}
                  </span>
                )}
                {memDetailsOpen ? (
                  <ChevronUp
                    className="h-3 w-3 shrink-0 opacity-75"
                    aria-hidden="true"
                  />
                ) : (
                  <ChevronDown
                    className="h-3 w-3 shrink-0 opacity-75"
                    aria-hidden="true"
                  />
                )}
              </button>
            )}
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-1.5 select-none">
            {/* Primary Process Controls for active command */}
            {isStartableStatus(status) ? (
              <button
                type="button"
                onClick={() => onStart(selectedProject.id, activeCommandId)}
                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md bg-[var(--dp-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--dp-accent-fg)] transition-colors duration-150 hover:bg-[var(--dp-accent-hover)] ${FOCUS_RING}`}
              >
                <Play className="h-3.5 w-3.5 fill-current" aria-hidden="true" />
                {activeMode === "launcher"
                  ? status === "launched"
                    ? isMulti
                      ? m.terminal.relaunchCurrent
                      : m.common.relaunch
                    : isMulti
                      ? m.terminal.launchCurrent
                      : m.common.launch
                  : isMulti
                    ? m.terminal.startCurrent
                    : m.common.start}
              </button>
            ) : (
              <>
                <button
                  type="button"
                  disabled={status === "stopping"}
                  onClick={() => onStop(selectedProject.id, activeCommandId)}
                  className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md bg-[var(--dp-danger)] px-3 py-1.5 text-xs font-semibold text-[var(--dp-danger-fg)] transition-colors duration-150 hover:bg-[var(--dp-danger-hover)] disabled:cursor-not-allowed disabled:opacity-50 ${FOCUS_RING}`}
                >
                  <Square
                    className="h-3.5 w-3.5 fill-current"
                    aria-hidden="true"
                  />
                  {status === "stopping"
                    ? m.common.stoppingEllipsis
                    : isMulti
                      ? m.terminal.stopCurrent
                      : m.common.stop}
                </button>
                <button
                  type="button"
                  disabled={isTransitioning}
                  onClick={() => onRestart(selectedProject.id, activeCommandId)}
                  title={m.terminal.restartTitle(
                    formatShortcut("Ctrl+Shift+R", platform)
                  )}
                  className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--dp-fg)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] disabled:cursor-not-allowed disabled:opacity-50 ${FOCUS_RING}`}
                >
                  <RotateCw
                    aria-hidden="true"
                    className={`h-3.5 w-3.5 ${
                      isTransitioning ? "motion-safe:animate-spin" : ""
                    }`}
                  />
                  {m.common.restart}
                </button>
              </>
            )}

            {/* Multi-command Batch Controls */}
            {isMulti && (
              <>
                {runningCmdCount < projectCommands.length && (
                  <button
                    type="button"
                    onClick={() => onStartAll(selectedProject)}
                    title={m.terminal.startAllTitle}
                    className={`inline-flex cursor-pointer items-center gap-1 rounded-md border border-[var(--dp-accent-border)] bg-[var(--dp-accent-soft)] px-2.5 py-1.5 text-xs font-medium text-[var(--dp-accent-text)] transition-colors hover:opacity-90 ${FOCUS_RING}`}
                  >
                    <Play
                      className="h-3 w-3 fill-current"
                      aria-hidden="true"
                    />
                    {m.common.startAll}
                  </button>
                )}
                {runningCmdCount > 0 && (
                  <button
                    type="button"
                    onClick={() => onStopAll(selectedProject.id)}
                    title={m.terminal.stopAllTitle}
                    className={`inline-flex cursor-pointer items-center gap-1 rounded-md border border-[var(--dp-danger-border)] bg-[var(--dp-danger-soft)] px-2.5 py-1.5 text-xs font-medium text-[var(--dp-danger-text)] transition-colors hover:opacity-90 ${FOCUS_RING}`}
                  >
                    <Square
                      className="h-3 w-3 fill-current"
                      aria-hidden="true"
                    />
                    {m.common.stopAll}
                  </button>
                )}
              </>
            )}

            <div
              className="mx-0.5 h-4 w-px bg-[var(--dp-border)]"
              aria-hidden="true"
            />

            {/* Utility Controls */}
            <button
              type="button"
              onClick={() => onOpenDir(activeCwd)}
              title={m.terminal.openCwdTitle}
              className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] px-2.5 py-1.5 text-xs text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              {m.common.folder}
            </button>

            <button
              type="button"
              onClick={() => onOpenInEditor(activeCwd)}
              aria-label={m.terminal.openInEditorAria}
              title={m.terminal.openInEditorTitle(settings.editorCommand)}
              className={`cursor-pointer rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] p-1.5 text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <Code2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            <button
              type="button"
              onClick={() => onOpenInExternalTerminal(activeCwd, activeShell)}
              aria-label={m.terminal.openExternalTermAria}
              title={m.terminal.openExternalTermTitle}
              className={`cursor-pointer rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] p-1.5 text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <TerminalIcon className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            {activeUrl && (
              <button
                type="button"
                onClick={() => onOpenUrl(activeUrl)}
                title={
                  liveDetectedUrl && liveDetectedUrl !== configuredUrl
                    ? m.terminal.openDetectedUrlTitle(activeUrl)
                    : m.terminal.openConfiguredUrlTitle(activeUrl)
                }
                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] px-2.5 py-1.5 text-xs font-medium text-[var(--dp-info-text)] transition-colors duration-150 hover:opacity-90 ${FOCUS_RING}`}
              >
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                {m.common.open}
              </button>
            )}

            <button
              type="button"
              onClick={() => (searchOpen ? closeSearchBar() : openSearchBar())}
              aria-pressed={searchOpen}
              aria-label={m.terminal.searchAria}
              title={m.terminal.searchTitle(formatShortcut("Ctrl+F", platform))}
              className={`cursor-pointer rounded-md border p-1.5 transition-colors duration-150 ${
                searchOpen
                  ? "border-[var(--dp-info-border)] bg-[var(--dp-info-soft)] text-[var(--dp-info-text)]"
                  : "border-[var(--dp-border)] bg-[var(--dp-surface)] text-[var(--dp-fg-secondary)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)]"
              } ${FOCUS_RING}`}
            >
              <Search className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            <button
              type="button"
              onClick={handleExportCurrent}
              aria-label={m.terminal.exportLogAria}
              title={m.terminal.exportLogTitle}
              className={`cursor-pointer rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] p-1.5 text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <Download className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            <button
              type="button"
              onClick={() => {
                clearHandlersRef.current.get(activeSessionKey)?.();
              }}
              aria-label={m.terminal.clearScreenAria}
              title={m.terminal.clear}
              className={`cursor-pointer rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] p-1.5 text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <Eraser className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            <button
              type="button"
              onClick={onCollapseLog}
              aria-label={m.terminal.collapseLogAria}
              title={m.terminal.collapseLogTitle(
                formatShortcut("Ctrl+J", platform)
              )}
              className={`cursor-pointer rounded-md border border-[var(--dp-border)] bg-[var(--dp-surface)] p-1.5 text-[var(--dp-fg-secondary)] transition-colors duration-150 hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              <PanelRightClose className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>

        {/* Multi-command Tab Bar */}
        {isMulti && (
          <div
            role="tablist"
            aria-label={m.terminal.modesTablistAria}
            className="dp-tablist mt-2.5 border-b border-[var(--dp-border)] pb-0.5 select-none"
          >
            {projectCommands.map((cmd, idx) => {
              const key = makeSessionKey(selectedProject.id, cmd.id);
              const cmdStatus = statuses[key] ?? "stopped";
              const isTabActive = activeCommand?.id === cmd.id;
              const isTabTransitioning =
                cmdStatus === "starting" || cmdStatus === "stopping";

              return (
                <button
                  key={cmd.id}
                  ref={(el) => {
                    if (el) {
                      tabRefs.current.set(cmd.id, el);
                    } else {
                      tabRefs.current.delete(cmd.id);
                    }
                  }}
                  type="button"
                  role="tab"
                  aria-selected={isTabActive}
                  tabIndex={isTabActive ? 0 : -1}
                  onClick={() => onSelectCommand(selectedProject.id, cmd.id)}
                  onKeyDown={(e) => handleTabKeyDown(e, idx)}
                  title={`${cmd.name}: ${cmd.command}`}
                  className={`dp-tab inline-flex cursor-pointer items-center gap-1.5 rounded-t-md px-2.5 py-1.5 text-xs font-medium transition-colors ${
                    isTabActive
                      ? "bg-[var(--dp-surface)] text-[var(--dp-info-text)]"
                      : "text-[var(--dp-fg-muted)] hover:bg-[var(--dp-surface)]/50 hover:text-[var(--dp-fg)]"
                  } ${FOCUS_RING}`}
                >
                  <span
                    aria-hidden="true"
                    className={`h-1.5 w-1.5 rounded-full ${
                      cmdStatus === "running"
                        ? "bg-[var(--dp-accent)]"
                        : cmdStatus === "launched"
                          ? "bg-[var(--dp-info)]"
                          : isTabTransitioning
                            ? "bg-[var(--dp-warning)] motion-safe:animate-pulse"
                            : "bg-[var(--dp-fg-muted)]"
                    }`}
                  />
                  <span>{cmd.name}</span>
                  {cmd.cwd && (
                    <span className="rounded border border-[var(--dp-border)] bg-[var(--dp-bg)] px-1 py-px font-mono-dev text-[10px] text-[var(--dp-fg-muted)]">
                      {cmd.cwd}
                    </span>
                  )}
                  {isActiveStatus(cmdStatus) &&
                    sessionMemoryMap?.[key] &&
                    sessionMemoryMap[key].rssBytes > 0 && (
                      <span className="rounded border border-[var(--dp-accent-border)] bg-[var(--dp-accent-soft)] px-1 py-px font-mono-dev text-[10px] tabular-nums text-[var(--dp-accent-text)]">
                        {formatBytesCompact(sessionMemoryMap[key].rssBytes)}
                      </span>
                    )}
                </button>
              );
            })}
          </div>
        )}

        {/* Metadata Strip */}
        <div className="mt-2 flex flex-wrap items-center gap-2 text-[11px]">
          <div className="inline-flex max-w-full items-center gap-1.5 rounded border border-[var(--dp-border)] bg-[var(--dp-bg)] px-2 py-0.5 text-[var(--dp-fg-secondary)]">
            <span className="text-[var(--dp-fg-muted)]">cwd</span>
            <span
              className="truncate font-mono-dev text-[var(--dp-fg)]"
              title={activeCwd}
            >
              {activeCwd}
            </span>
            <button
              type="button"
              onClick={handleCopyCwd}
              aria-label={m.terminal.copyCwdAria}
              title={copiedCwd ? m.common.copied : m.terminal.copyCwdTitle}
              className={`ml-0.5 cursor-pointer rounded p-0.5 text-[var(--dp-fg-muted)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
            >
              {copiedCwd ? (
                <Check
                  className="h-3 w-3 text-[var(--dp-accent)]"
                  aria-hidden="true"
                />
              ) : (
                <Copy className="h-3 w-3" aria-hidden="true" />
              )}
            </button>
          </div>

          <div className="inline-flex items-center gap-1.5 rounded border border-[var(--dp-border)] bg-[var(--dp-bg)] px-2 py-0.5 text-[var(--dp-fg-secondary)]">
            <span className="text-[var(--dp-fg-muted)]">shell</span>
            <span className="font-mono-dev text-[var(--dp-fg)]">
              {activeShell}
            </span>
          </div>

          <div className="inline-flex min-w-0 max-w-xl items-center gap-1.5 rounded border border-[var(--dp-border)] bg-[var(--dp-bg)] px-2 py-0.5 text-[var(--dp-fg-secondary)]">
            <span className="text-[var(--dp-fg-muted)]">cmd</span>
            <span
              className="truncate font-mono-dev text-[var(--dp-accent-text)]"
              title={activeCmdText}
            >
              {activeCmdText}
            </span>
          </div>

          {isActiveStatus(status) && (
            <div className="inline-flex flex-wrap items-center gap-1.5 rounded border border-[var(--dp-border)] bg-[var(--dp-bg)] px-2 py-0.5 text-[var(--dp-fg-secondary)]">
              <span className="text-[var(--dp-fg-muted)]">
                {m.terminal.memLabel}
              </span>
              {activeSessionMemory && activeSessionMemory.rssBytes > 0 ? (
                <span className="inline-flex flex-wrap items-center gap-1.5 font-mono-dev tabular-nums">
                  <span className="font-medium text-[var(--dp-fg)]">
                    {m.terminal.memRss(
                      formatBytes(activeSessionMemory.rssBytes)
                    )}
                  </span>
                  <span className="text-[var(--dp-border-strong)]">·</span>
                  <span>
                    {m.terminal.memPrivate(
                      formatBytes(activeSessionMemory.privateBytes)
                    )}
                  </span>
                  {systemTotalMemoryBytes > 0 && (
                    <>
                      <span className="text-[var(--dp-border-strong)]">·</span>
                      <span>
                        {formatMemoryShare(
                          activeSessionMemory.rssBytes,
                          systemTotalMemoryBytes
                        )}
                      </span>
                    </>
                  )}
                  <span className="text-[var(--dp-border-strong)]">·</span>
                  <span>
                    {m.terminal.memPeak(formatBytes(activeSessionPeak))}
                  </span>
                  <span className="text-[var(--dp-border-strong)]">·</span>
                  <span className="text-[var(--dp-fg-muted)]">
                    {m.terminal.memProcs(activeSessionMemory.processCount)}
                  </span>
                </span>
              ) : (
                <span className="font-mono-dev text-[var(--dp-fg-muted)]">
                  {m.terminal.memMeasuring}
                </span>
              )}
              {isMulti &&
                activeSessionMemory &&
                projectTotalMemoryBytes > activeSessionMemory.rssBytes && (
                  <>
                    <span className="text-[var(--dp-border-strong)]">|</span>
                    <span className="font-mono-dev text-[var(--dp-info-text)] tabular-nums">
                      {m.terminal.memProjectTotal(
                        formatBytesCompact(projectTotalMemoryBytes)
                      )}
                    </span>
                  </>
                )}
            </div>
          )}
        </div>

        {/* Running Session Config Drift Notice */}
        {configDrifted && runningSnapshot && (
          <div
            title={m.terminal.configDriftTooltip(
              runningSnapshot.command,
              currentConfigSnapshot.command
            )}
            className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-md border border-[var(--dp-warning-border)] bg-[var(--dp-warning-soft)] px-2.5 py-1.5 text-[11px] text-[var(--dp-warning-text)]"
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <AlertTriangle
                className="h-3.5 w-3.5 shrink-0"
                aria-hidden="true"
              />
              <span className="truncate font-medium">
                {m.terminal.configDriftNotice}
              </span>
            </div>
            <button
              type="button"
              onClick={() => onRestart(selectedProject.id, activeCommandId)}
              className={`inline-flex shrink-0 cursor-pointer items-center gap-1 rounded border border-[var(--dp-warning-border)] bg-[var(--dp-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--dp-fg)] transition-colors hover:bg-[var(--dp-surface-hover)] ${FOCUS_RING}`}
            >
              <RotateCw className="h-3 w-3" aria-hidden="true" />
              {m.terminal.restartToApply}
            </button>
          </div>
        )}

        {/* Inline Expandable Session Process Tree Memory Breakdown */}
        {memDetailsOpen && isActiveStatus(status) && activeSessionMemory && (
          <TerminalMemoryDetails
            memDetailsId={memDetailsId}
            activeSessionMemory={activeSessionMemory}
            onOpenMemoryMonitor={onOpenMemoryMonitor}
            focusRingClass={FOCUS_RING}
          />
        )}
      </header>

      {/* Persistent Terminal Container */}
      <div
        style={
          {
            "--dp-pty-bg": ptyBg,
            "--dp-pty-fg": ptyFg,
            backgroundColor: ptyBg,
          } as CSSProperties
        }
        className="relative flex-1 overflow-hidden p-3"
      >
        {/* Floating Terminal Search Bar */}
        {searchOpen && (
          <TerminalSearchBar
            searchInputRef={searchInputRef}
            searchQuery={searchQuery}
            onChangeQuery={setSearchQuery}
            searchCaseSensitive={searchCaseSensitive}
            onToggleCaseSensitive={() => setSearchCaseSensitive((v) => !v)}
            searchRegex={searchRegex}
            onToggleRegex={() => setSearchRegex((v) => !v)}
            searchMatchInfo={searchMatchInfo}
            onStep={runSearchStep}
            onClose={closeSearchBar}
            focusRingClass={FOCUS_RING}
          />
        )}

        {mountedIds.map((sessionKey) => (
          <ProjectTerminalPane
            key={sessionKey}
            sessionKey={sessionKey}
            isActive={sessionKey === activeSessionKey && isVisible}
            terminalTheme={terminalTheme}
            fontSize={settings.terminalFontSize}
            lineHeight={settings.terminalLineHeight}
            cursorStyle={settings.terminalCursorStyle}
            cursorBlink={settings.terminalCursorBlink}
            scrollback={settings.terminalScrollback}
            subscribeOutput={subscribeOutput}
            fetchHistory={fetchHistory}
            reportTerminalSize={reportTerminalSize}
            onSizeMeasured={handleSizeMeasured}
            registerClearHandler={registerClearHandler}
            registerSearchAddon={registerSearchAddon}
            registerExportHandler={registerExportHandler}
            registerFocusHandler={registerFocusHandler}
            onOpenSearch={openSearchBar}
            onOpenUrl={onOpenUrl}
            onClearSession={onClearHistory}
            onExportCurrent={handleExportCurrent}
            onNotify={onNotify}
          />
        ))}
      </div>

      {/* Bottom Terminal Status Bar */}
      <footer className="flex h-7 shrink-0 items-center justify-between border-t border-[var(--dp-border)] bg-[var(--dp-sidebar)] px-3.5 text-[11px] text-[var(--dp-fg-muted)] select-none">
        <div className="flex items-center gap-2">
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 rounded-full ${
              status === "running"
                ? "bg-[var(--dp-accent)]"
                : status === "launched"
                  ? "bg-[var(--dp-info)]"
                  : status === "starting" || status === "stopping"
                    ? "bg-[var(--dp-warning)]"
                    : "bg-[var(--dp-fg-muted)]"
            }`}
          />
          <span>
            {status === "running"
              ? activeMode === "launcher"
                ? m.terminal.footerLauncherRunning
                : m.terminal.footerRunning(
                    formatShortcut("Ctrl+F", platform),
                    formatClickShortcut(platform, locale)
                  )
              : status === "launched"
                ? m.terminal.footerLaunched
                : status === "stopping"
                  ? activeMode === "launcher"
                    ? m.terminal.footerLauncherStopping
                    : m.terminal.footerStopping
                  : status === "starting"
                    ? m.terminal.footerStarting
                    : activeMode === "launcher"
                      ? m.terminal.footerLauncherStopped
                      : m.terminal.footerStopped}
          </span>
        </div>

        <div className="flex items-center gap-3 font-mono-dev text-[10px] tabular-nums text-[var(--dp-fg-secondary)]">
          {isActiveStatus(status) &&
            activeSessionMemory &&
            activeSessionMemory.rssBytes > 0 && (
              <>
                <button
                  type="button"
                  onClick={onOpenMemoryMonitor}
                  title={m.terminal.memoryBadgeTitle(
                    formatBytes(activeSessionMemory.rssBytes),
                    formatBytes(activeSessionMemory.privateBytes),
                    activeSessionMemory.processCount
                  )}
                  className={`inline-flex cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-[var(--dp-fg-secondary)] transition-colors hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${FOCUS_RING}`}
                >
                  <MemoryStick
                    className="h-3 w-3 text-[var(--dp-accent)]"
                    aria-hidden="true"
                  />
                  <span>
                    RAM {formatBytesCompact(activeSessionMemory.rssBytes)}
                    {systemTotalMemoryBytes > 0
                      ? ` (${formatMemoryShare(activeSessionMemory.rssBytes, systemTotalMemoryBytes)})`
                      : activeSessionMemory.processCount > 1
                        ? ` (${activeSessionMemory.processCount})`
                        : ""}
                  </span>
                </button>
                <span className="text-[var(--dp-border-strong)]">|</span>
              </>
            )}
          {activeSize && (
            <span>
              {activeSize.cols} × {activeSize.rows}
            </span>
          )}
          <span className="text-[var(--dp-border-strong)]">|</span>
          <span>{activeShell}</span>
          <span className="text-[var(--dp-border-strong)]">|</span>
          <span>UTF-8</span>
        </div>
      </footer>
    </main>
  );
}
