import { createContext, useContext, type ReactNode } from "react";
import { useMemoryMonitor, type UseMemoryMonitorOptions } from "../hooks/useMemoryMonitor";

type Monitor = ReturnType<typeof useMemoryMonitor>;
const MemoryContext = createContext<Monitor | null>(null);

export function MemoryProvider({ children, ...options }: UseMemoryMonitorOptions & { children: ReactNode }) {
  const monitor = useMemoryMonitor(options);
  return <MemoryContext.Provider value={monitor}>{children}</MemoryContext.Provider>;
}

export function MemoryData({ children }: { children: (monitor: Monitor) => ReactNode }) {
  const monitor = useContext(MemoryContext);
  return monitor && children(monitor);
}
