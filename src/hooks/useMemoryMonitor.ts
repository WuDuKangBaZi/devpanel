import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useWorkspace } from "./useWorkspace";
import type {
  MemoryHistoryPoint,
  MemorySnapshot,
  SessionMemoryInfo,
} from "../types/project";
import { MemoryPoller, memoryPeriod } from "../utils/memoryPolling";
import { buildSessionMemoryMap } from "../utils/memoryFormat";

export type MemoryRefreshInterval = 1000 | 2000 | 5000;

export interface UseMemoryMonitorOptions {
  isModalOpen: boolean;
  includeTopProcesses: boolean;
  activeSessionSignature?: string;
  visible?: boolean;
}

const MAX_HISTORY_POINTS = 60;
const MAX_SESSION_HISTORY_POINTS = 30;
const TOP_PROCESSES_LIMIT = 30;

function getErrorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}

export function useMemoryMonitor({
  isModalOpen,
  includeTopProcesses,
  activeSessionSignature = "",
  visible = true,
}: UseMemoryMonitorOptions) {
  const { invoke } = useWorkspace();
  const [snapshot, setSnapshot] = useState<MemorySnapshot | null>(null);
  const [history, setHistory] = useState<MemoryHistoryPoint[]>([]);
  const [sessionHistory, setSessionHistory] = useState<
    Record<string, number[]>
  >({});
  const [sessionPeaks, setSessionPeaks] = useState<Record<string, number>>({});
  const [paused, setPaused] = useState(false);
  const [intervalMs, setIntervalMs] = useState<MemoryRefreshInterval>(2000);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [poller] = useState(() => new MemoryPoller());
  const hasSnapshotRef = useRef(false);
  const optionsRef = useRef({ isModalOpen, includeTopProcesses });
  optionsRef.current = { isModalOpen, includeTopProcesses };

  const fetchSnapshot = useCallback(async () => {
    if (!hasSnapshotRef.current) {
      setLoading(true);
    }

    const wantTop =
      (optionsRef.current.isModalOpen && optionsRef.current.includeTopProcesses);

    try {
      const next = await invoke<MemorySnapshot>("get_memory_snapshot", {
        includeTopProcesses: wantTop,
        topLimit: TOP_PROCESSES_LIMIT,
      });

      hasSnapshotRef.current = true;
      setSnapshot((prev) => {
        if (
          !wantTop &&
          prev &&
          prev.topProcesses.length > 0 &&
          next.topProcesses.length === 0
        ) {
          return { ...next, topProcesses: prev.topProcesses };
        }
        return next;
      });
      setError(null);

      setHistory((prev) => {
        const point: MemoryHistoryPoint = {
          timestampMs: next.timestampMs,
          systemPercent: next.system.usagePercent,
          systemUsedBytes: next.system.usedBytes,
          managedRssBytes: next.managedTotalRssBytes,
          appRssBytes: next.appRssBytes,
        };
        const updated = [...prev, point];
        return updated.length > MAX_HISTORY_POINTS
          ? updated.slice(updated.length - MAX_HISTORY_POINTS)
          : updated;
      });

      setSessionHistory((prev) => {
        const nextMap: Record<string, number[]> = {};
        for (const session of next.sessions) {
          const existing = prev[session.sessionKey] ?? [];
          const updated = [...existing, session.rssBytes];
          nextMap[session.sessionKey] =
            updated.length > MAX_SESSION_HISTORY_POINTS
              ? updated.slice(updated.length - MAX_SESSION_HISTORY_POINTS)
              : updated;
        }
        return nextMap;
      });

      setSessionPeaks((prev) => {
        const nextPeaks: Record<string, number> = {};
        for (const session of next.sessions) {
          nextPeaks[session.sessionKey] = Math.max(
            prev[session.sessionKey] ?? 0,
            session.rssBytes
          );
        }
        return nextPeaks;
      });
    } catch (err) {
      setError(getErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  const refreshNow = useCallback(() => {
    if (visible) void poller.refresh(fetchSnapshot);
  }, [fetchSnapshot, poller, visible]);

  const clearHistory = useCallback(() => {
    setHistory([]);
  }, []);

  const period = memoryPeriod(visible, paused, isModalOpen, intervalMs, !!activeSessionSignature);
  useEffect(() => poller.watch(period, fetchSnapshot),
    [poller, period, fetchSnapshot, isModalOpen, includeTopProcesses, activeSessionSignature]);

  const sessionMemoryMap = useMemo<Record<string, SessionMemoryInfo>>(
    () => buildSessionMemoryMap(snapshot?.sessions ?? []),
    [snapshot?.sessions]
  );

  return {
    snapshot,
    history,
    sessionMemoryMap,
    sessionHistory,
    sessionPeaks,
    paused,
    setPaused,
    intervalMs,
    setIntervalMs,
    loading,
    error,
    refreshNow,
    clearHistory,
  };
}
