export type ProjectStatus =
  | "stopped"
  | "starting"
  | "running"
  | "stopping"
  | "launched";

export type RunMode = "service" | "launcher";

export interface RetryPolicy { limit: number; delayMs: number }

export interface HealthCheck {
  tcp?: number;
  http?: number;
  path?: string;
  status?: number;
  contains?: string;
  keyword?: string;
  timeoutMs: number;
  intervalMs: number;
}

export interface Readiness {
  health?: HealthCheck | null;
  run: number;
  phase: "waiting" | "ready" | "timeout";
  reason?: string;
}

export interface ProjectCommand {
  id: string;
  name: string;
  command: string;
  cwd?: string;
  shell?: string;
  url?: string;
  env?: Record<string, string>;
  autoStart?: boolean;
  mode?: RunMode;
  health?: HealthCheck;
  retry?: RetryPolicy;
}

export interface ProjectConfig {
  id: string;
  name: string;
  cwd: string;
  command: string;
  shell?: string;
  url?: string;
  group?: string;
  commands?: ProjectCommand[];
  env?: Record<string, string>;
  autoStart?: boolean;
  mode?: RunMode;
  health?: HealthCheck;
  retry?: RetryPolicy;
}

export interface CommandOption {
  id: string;
  label: string;
  command: string;
  cwd?: string | null;
  url?: string | null;
}

export interface DetectedProject {
  cwd: string;
  suggestedId: string;
  suggestedName: string;
  projectType: string;
  group?: string | null;
  shell?: string | null;
  command: string;
  url?: string | null;
  packageManager?: string | null;
  alternatives: CommandOption[];
  commands: CommandOption[];
  summary: string;
}

export interface BindingTarget {
  projectId: string;
  commandId?: string;
}

export interface LaunchBinding {
  id: string;
  name: string;
  description?: string;
  targets: BindingTarget[];
  dependencies?: Record<string, string[]>;
  continueIndependent?: boolean;
  waitMs?: number;
  sequential?: boolean;
  delayMs?: number;
  autoStart?: boolean;
}

export interface ImportOptions {
  choices: Record<string, "overwrite" | "skip" | "copy">;
  replaceEnv: boolean;
  revision?: number;
}

export interface ImportPlan {
  revision: number;
  conflicts: string[];
  added: string[];
  overwritten: string[];
  copies: Record<string, string>;
  bindingConflicts: string[];
  autoKeys: string[];
  unresolved: string[];
}

export interface ConfigPayload {
  revision: number;
  projects: ProjectConfig[];
  groups: string[];
  bindings: LaunchBinding[];
  configPath: string;
  error?: string | null;
}

export interface ImportPreviewItem {
  projectId: string;
  projectName: string;
  commandId?: string | null;
  commandName?: string | null;
  command: string;
  cwd: string;
  autoStart: boolean;
  envCount: number;
}

export interface ImportPreview {
  filePath: string;
  rawJson: string;
  projectCount: number;
  groupCount: number;
  bindingCount: number;
  autoStartCount: number;
  envVarCount: number;
  items: ImportPreviewItem[];
}

export interface PtyOutputEvent {
  at: number;
  id: string;
  data: string;
  seq: number;
}

export interface PtyHistoryPayload {
  marks?: [number, number][];
  data: string;
  seq: number;
}

export interface SessionConfigSnapshot {
  run?: number;
  health?: HealthCheck | null;
  command: string;
  cwd: string;
  shell?: string | null;
  env: Record<string, string>;
  mode: RunMode;
}

export interface PtyStatusEvent {
  id: string;
  status: ProjectStatus;
  exitCode?: number | null;
  configSnapshot?: SessionConfigSnapshot | null;
}

export interface PtyUrlEvent {
  id: string;
  url?: string | null;
}

export interface TerminalSize {
  cols: number;
  rows: number;
}

export interface SystemMemoryInfo {
  totalBytes: number;
  usedBytes: number;
  availableBytes: number;
  usagePercent: number;
  swapTotalBytes: number;
  swapUsedBytes: number;
}

export interface ProcessMemoryEntry {
  pid: number;
  parentPid: number;
  name: string;
  rssBytes: number;
  privateBytes: number;
  sessionKey?: string | null;
}

export interface SessionMemoryInfo {
  sessionKey: string;
  rootPid?: number | null;
  rssBytes: number;
  privateBytes: number;
  processCount: number;
  processes: ProcessMemoryEntry[];
}

export interface MemorySnapshot {
  timestampMs: number;
  system: SystemMemoryInfo;
  appRssBytes: number;
  appPrivateBytes: number;
  appProcessCount: number;
  managedTotalRssBytes: number;
  managedTotalPrivateBytes: number;
  managedProcessCount: number;
  sessions: SessionMemoryInfo[];
  topProcesses: ProcessMemoryEntry[];
}

export interface MemoryHistoryPoint {
  timestampMs: number;
  systemPercent: number;
  systemUsedBytes: number;
  managedRssBytes: number;
  appRssBytes: number;
}
