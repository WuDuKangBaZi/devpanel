import { useEffect, useRef, useState } from "react";
import { useWorkspace } from "../../hooks/useWorkspace";
import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import {
  ClipboardPaste,
  Copy,
  Download,
  Eraser,
  Search,
  TextSelect,
} from "lucide-react";
import { attachStream } from "../../utils/terminalStream";
import type { OutputChunk } from "../../hooks/useDevPanel";
import type { CursorStyle } from "../../hooks/useSettings";
import { useI18n } from "../../i18n";
import type { TerminalSize } from "../../types/project";
import { copyTextToClipboard } from "./StatusBadge";

export interface ProjectTerminalPaneProps {
  sessionKey: string;
  isActive: boolean;
  terminalTheme: ITheme;
  fontSize: number;
  lineHeight: number;
  cursorStyle: CursorStyle;
  cursorBlink: boolean;
  scrollback: number;
  subscribeOutput: (id: string, cb: (chunk: OutputChunk) => void) => () => void;
  fetchHistory: (id: string, since: number) => Promise<OutputChunk>;
  reportTerminalSize: (id: string, size: TerminalSize) => void;
  onSizeMeasured: (id: string, size: TerminalSize) => void;
  registerClearHandler: (id: string, fn: (() => void) | null) => void;
  registerSearchAddon: (id: string, addon: SearchAddon | null) => void;
  registerExportHandler: (id: string, fn: (() => string) | null) => void;
  registerFocusHandler: (id: string, fn: (() => void) | null) => void;
  onOpenSearch: () => void;
  onOpenUrl: (url: string) => void;
  onClearSession: (id: string) => Promise<number>;
  onExportCurrent: () => void;
  onNotify?: (message: string, type?: "info" | "success" | "error") => void;
}

export interface TerminalContextMenuState {
  x: number;
  y: number;
  hasSelection: boolean;
}

export const SEARCH_DECORATIONS = {
  matchBackground: "#475569",
  matchOverviewRuler: "#64748b",
  activeMatchBackground: "#0284c7",
  activeMatchColorOverviewRuler: "#38bdf8",
};

export function ProjectTerminalPane({
  sessionKey,
  isActive,
  terminalTheme,
  fontSize,
  lineHeight,
  cursorStyle,
  cursorBlink,
  scrollback,
  subscribeOutput,
  fetchHistory,
  reportTerminalSize,
  onSizeMeasured,
  registerClearHandler,
  registerSearchAddon,
  registerExportHandler,
  registerFocusHandler,
  onOpenSearch,
  onOpenUrl,
  onClearSession,
  onExportCurrent,
  onNotify,
}: ProjectTerminalPaneProps) {
  const { invoke } = useWorkspace();
  const { m } = useI18n();
  const mRef = useRef(m);
  mRef.current = m;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitAddonRef = useRef<FitAddon | null>(null);
  const cursor = useRef(0);
  const clearRef = useRef<() => void>(() => {});
  const disconnect = useRef<() => void>(() => {});
  const [streamEpoch, setStreamEpoch] = useState(0);
  const clearing = useRef(false);
  const needsRefreshRef = useRef(false);
  const isActiveRef = useRef(isActive);
  isActiveRef.current = isActive;
  const onClearSessionRef = useRef(onClearSession);
  onClearSessionRef.current = onClearSession;
  const onOpenSearchRef = useRef(onOpenSearch);
  onOpenSearchRef.current = onOpenSearch;
  const onOpenUrlRef = useRef(onOpenUrl);
  onOpenUrlRef.current = onOpenUrl;
  const onExportCurrentRef = useRef(onExportCurrent);
  onExportCurrentRef.current = onExportCurrent;
  const onNotifyRef = useRef(onNotify);
  onNotifyRef.current = onNotify;
  const [contextMenu, setContextMenu] =
    useState<TerminalContextMenuState | null>(null);

  const initialOptionsRef = useRef({
    theme: terminalTheme,
    fontSize,
    lineHeight,
    cursorStyle,
    cursorBlink,
    scrollback,
  });
  initialOptionsRef.current = {
    theme: terminalTheme,
    fontSize,
    lineHeight,
    cursorStyle,
    cursorBlink,
    scrollback,
  };

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const init = initialOptionsRef.current;
    const term = new Terminal({
      cursorBlink: init.cursorBlink,
      cursorStyle: init.cursorStyle,
      fontSize: init.fontSize,
      lineHeight: init.lineHeight,
      fontFamily:
        "'JetBrains Mono', 'Cascadia Code', 'Fira Code', Consolas, monospace",
      scrollback: init.scrollback,
      theme: init.theme,
      allowProposedApi: true,
    });

    const fitAddon = new FitAddon();
    const searchAddon = new SearchAddon();
    const webLinksAddon = new WebLinksAddon((event, uri) => {
      if (event.ctrlKey || event.metaKey) {
        onOpenUrlRef.current(uri);
      }
    });
    term.loadAddon(fitAddon);
    term.loadAddon(searchAddon);
    term.loadAddon(webLinksAddon);
    term.open(container);

    const viewport = container.querySelector(
      ".xterm-viewport"
    ) as HTMLElement | null;
    if (viewport && init.theme.background) {
      viewport.style.backgroundColor = init.theme.background;
    }

    termRef.current = term;
    fitAddonRef.current = fitAddon;
    registerSearchAddon(sessionKey, searchAddon);
    registerFocusHandler(sessionKey, () => term.focus());
    registerExportHandler(sessionKey, () => {
      const buf = term.buffer.active;
      const lines: string[] = [];
      for (let i = 0; i < buf.length; i += 1) {
        lines.push(buf.getLine(i)?.translateToString(true) ?? "");
      }
      while (lines.length > 0 && lines[lines.length - 1] === "") {
        lines.pop();
      }
      return lines.join("\n");
    });

    const copySelection = (): boolean => {
      if (!term.hasSelection()) return false;
      const selected = term.getSelection();
      if (!selected) return false;
      term.clearSelection();
      void copyTextToClipboard(selected).then((ok) => {
        onNotifyRef.current?.(
          ok
            ? mRef.current.terminal.copiedSelection
            : mRef.current.terminal.copyFailed,
          ok ? "success" : "error"
        );
        term.focus();
      });
      return true;
    };

    const pasteFromClipboard = async () => {
      try {
        if (!navigator.clipboard?.readText) {
          onNotifyRef.current?.(
            mRef.current.terminal.clipboardReadUnsupported,
            "error"
          );
          return;
        }
        const text = await navigator.clipboard.readText();
        if (text) {
          term.paste(text);
        }
        term.focus();
      } catch {
        onNotifyRef.current?.(mRef.current.terminal.pasteFailed, "error");
      }
    };

    // Intercept Ctrl+C (when text selected) and Ctrl+F (search)
    let suppressCtrlCKeyup = false;
    term.attachCustomKeyEventHandler((event: KeyboardEvent) => {
      const key = event.key.toLowerCase();
      const isPrimary = (event.ctrlKey || event.metaKey) && !event.altKey;

      if (isPrimary && !event.shiftKey && key === "f") {
        if (event.type === "keydown") {
          event.preventDefault();
          onOpenSearchRef.current();
        }
        return false;
      }

      if (isPrimary && !event.shiftKey && key === "c") {
        if (event.type === "keydown") {
          if (term.hasSelection()) {
            event.preventDefault();
            suppressCtrlCKeyup = true;
            copySelection();
            return false;
          }
          suppressCtrlCKeyup = false;
          return true;
        }
        if (suppressCtrlCKeyup) {
          if (event.type === "keyup") {
            suppressCtrlCKeyup = false;
          }
          return false;
        }
        return true;
      }

      if (isPrimary && event.shiftKey && key === "c") {
        if (event.type === "keydown") {
          event.preventDefault();
          copySelection();
        }
        return false;
      }

      if (
        event.ctrlKey &&
        !event.shiftKey &&
        !event.altKey &&
        event.key === "Insert"
      ) {
        if (event.type === "keydown" && term.hasSelection()) {
          event.preventDefault();
          copySelection();
        }
        return false;
      }

      if (isPrimary && !event.shiftKey && key === "v") {
        return false;
      }

      if (isPrimary && event.shiftKey && key === "v") {
        if (event.type === "keydown") {
          event.preventDefault();
          void pasteFromClipboard();
        }
        return false;
      }

      return true;
    });

    const syncSize = () => {
      if (!isActiveRef.current) return;
      if (container.clientWidth === 0 || container.clientHeight === 0) return;
      try {
        fitAddon.fit();
        const size = { cols: term.cols, rows: term.rows };
        reportTerminalSize(sessionKey, size);
        onSizeMeasured(sessionKey, size);
        invoke("resize_pty", { id: sessionKey, ...size }).catch(() => {});
      } catch {
        // Ignore transient resize errors while hidden
      }
    };

    cursor.current = 0;
    clearRef.current = async () => {
      if (clearing.current) return;
      clearing.current = true;
      disconnect.current();
      try {
        const seq = await onClearSessionRef.current(sessionKey);
        if (termRef.current !== term) return;
        cursor.current = seq;
        term.write("\x1b[2J\x1b[3J\x1b[H");
      } catch (err) {
        onNotifyRef.current?.(String(err), "error");
      } finally {
        clearing.current = false;
        if (termRef.current === term) setStreamEpoch(value => value + 1);
      }
    };
    registerClearHandler(sessionKey, clearRef.current);

    const dataDisposable = term.onData((data) => {
      invoke("write_pty", { id: sessionKey, data }).catch(() => {});
    });

    const observer = new ResizeObserver(() => {
      syncSize();
    });
    observer.observe(container);

    requestAnimationFrame(syncSize);

    return () => {
      observer.disconnect();
      dataDisposable.dispose();
      disconnect.current();
      registerClearHandler(sessionKey, null);
      registerSearchAddon(sessionKey, null);
      registerExportHandler(sessionKey, null);
      registerFocusHandler(sessionKey, null);
      term.dispose();
      termRef.current = null;
      fitAddonRef.current = null;
    };
  }, [
    sessionKey,
    reportTerminalSize,
    onSizeMeasured,
    registerClearHandler,
    registerSearchAddon,
    registerExportHandler,
    registerFocusHandler,
  ]);

  useEffect(() => {
    const term = termRef.current;
    if (!term || !isActive || clearing.current) return;
    const close = attachStream(
      cursor,
      cb => subscribeOutput(sessionKey, cb),
      since => fetchHistory(sessionKey, since),
      bytes => term.write(bytes),
      () => term.write("\x1bc")
    );
    disconnect.current = close;
    return close;
  }, [isActive, sessionKey, streamEpoch, subscribeOutput, fetchHistory]);

  // Apply theme & terminal preferences live without recreating the PTY view
  useEffect(() => {
    const term = termRef.current;
    const container = containerRef.current;
    const fitAddon = fitAddonRef.current;
    if (!term) return;

    term.options.theme = terminalTheme;
    term.options.fontSize = fontSize;
    term.options.lineHeight = lineHeight;
    term.options.cursorStyle = cursorStyle;
    term.options.cursorBlink = cursorBlink;
    term.options.scrollback = scrollback;

    const viewport = container?.querySelector(
      ".xterm-viewport"
    ) as HTMLElement | null;
    if (viewport && terminalTheme.background) {
      viewport.style.backgroundColor = terminalTheme.background;
    }

    if (
      isActiveRef.current &&
      fitAddon &&
      container &&
      container.clientWidth > 0 &&
      container.clientHeight > 0
    ) {
      term.refresh(0, Math.max(0, term.rows - 1));
      needsRefreshRef.current = false;
      try {
        fitAddon.fit();
        const size = { cols: term.cols, rows: term.rows };
        reportTerminalSize(sessionKey, size);
        onSizeMeasured(sessionKey, size);
        invoke("resize_pty", { id: sessionKey, ...size }).catch(() => {});
      } catch {
        // Ignore transient fit failure
      }
    } else {
      needsRefreshRef.current = true;
    }
  }, [
    terminalTheme,
    fontSize,
    lineHeight,
    cursorStyle,
    cursorBlink,
    scrollback,
    sessionKey,
    reportTerminalSize,
    onSizeMeasured,
  ]);

  useEffect(() => {
    if (!isActive) return;
    const raf = requestAnimationFrame(() => {
      const container = containerRef.current;
      const term = termRef.current;
      const fitAddon = fitAddonRef.current;
      if (!container || !term || !fitAddon) return;
      if (container.clientWidth === 0 || container.clientHeight === 0) return;
      try {
        if (needsRefreshRef.current) {
          term.refresh(0, Math.max(0, term.rows - 1));
          needsRefreshRef.current = false;
        }
        fitAddon.fit();
        const size = { cols: term.cols, rows: term.rows };
        reportTerminalSize(sessionKey, size);
        onSizeMeasured(sessionKey, size);
        invoke("resize_pty", { id: sessionKey, ...size }).catch(() => {});
        term.focus();
      } catch {
        // Ignore
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [isActive, sessionKey, reportTerminalSize, onSizeMeasured]);

  useEffect(() => {
    if (!isActive && contextMenu) {
      setContextMenu(null);
    }
  }, [isActive, contextMenu]);

  useEffect(() => {
    if (!contextMenu) return;
    const handlePointerDown = (event: MouseEvent) => {
      if (
        menuRef.current &&
        !menuRef.current.contains(event.target as Node)
      ) {
        setContextMenu(null);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setContextMenu(null);
        termRef.current?.focus();
      }
    };
    const handleBlur = () => setContextMenu(null);

    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("blur", handleBlur);
    };
  }, [contextMenu]);

  const handleContextMenu = (event: React.MouseEvent<HTMLDivElement>) => {
    event.preventDefault();
    const x = Math.max(8, Math.min(event.clientX, window.innerWidth - 188));
    const y = Math.max(8, Math.min(event.clientY, window.innerHeight - 216));
    setContextMenu({
      x,
      y,
      hasSelection: termRef.current?.hasSelection() ?? false,
    });
  };

  const handleMenuCopy = async () => {
    const term = termRef.current;
    setContextMenu(null);
    if (!term || !term.hasSelection()) return;
    const selected = term.getSelection();
    if (!selected) return;
    term.clearSelection();
    const ok = await copyTextToClipboard(selected);
    onNotifyRef.current?.(
      ok
        ? mRef.current.terminal.copiedSelection
        : mRef.current.terminal.copyFailed,
      ok ? "success" : "error"
    );
    term.focus();
  };

  const handleMenuPaste = async () => {
    const term = termRef.current;
    setContextMenu(null);
    if (!term) return;
    try {
      if (!navigator.clipboard?.readText) {
        onNotifyRef.current?.(
          mRef.current.terminal.clipboardReadUnsupported,
          "error"
        );
        return;
      }
      const text = await navigator.clipboard.readText();
      if (text) {
        term.paste(text);
      }
      term.focus();
    } catch {
      onNotifyRef.current?.(mRef.current.terminal.pasteFailed, "error");
    }
  };

  const handleMenuSelectAll = () => {
    const term = termRef.current;
    setContextMenu(null);
    if (!term) return;
    term.selectAll();
    term.focus();
  };

  const handleMenuClear = () => {
    const term = termRef.current;
    setContextMenu(null);
    if (!term) return;
    clearRef.current();
    term.focus();
  };

  return (
    <div
      onContextMenu={handleContextMenu}
      className={isActive ? "relative h-full w-full" : "hidden h-full w-full"}
    >
      <div ref={containerRef} className="h-full w-full" />

      {contextMenu && (
        <div
          ref={menuRef}
          role="menu"
          aria-label={m.terminal.contextMenuAria}
          style={{
            left: contextMenu.x,
            top: contextMenu.y,
            boxShadow: "var(--dp-shadow)",
          }}
          className="fixed z-50 w-44 rounded-lg border border-[var(--dp-border)] bg-[var(--dp-modal)] py-1 text-xs text-[var(--dp-fg)] select-none"
        >
          <button
            type="button"
            role="menuitem"
            disabled={!contextMenu.hasSelection}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => void handleMenuCopy()}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)] disabled:cursor-not-allowed disabled:opacity-40"
          >
            <span className="inline-flex items-center gap-2">
              <Copy className="h-3.5 w-3.5" aria-hidden="true" />
              {m.common.copy}
            </span>
            <kbd className="font-mono-dev text-[10px] text-[var(--dp-fg-muted)]">
              Ctrl+C
            </kbd>
          </button>

          <button
            type="button"
            role="menuitem"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => void handleMenuPaste()}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)]"
          >
            <span className="inline-flex items-center gap-2">
              <ClipboardPaste className="h-3.5 w-3.5" aria-hidden="true" />
              {m.terminal.paste}
            </span>
            <kbd className="font-mono-dev text-[10px] text-[var(--dp-fg-muted)]">
              Ctrl+V
            </kbd>
          </button>

          <button
            type="button"
            role="menuitem"
            onMouseDown={(e) => e.preventDefault()}
            onClick={handleMenuSelectAll}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)]"
          >
            <span className="inline-flex items-center gap-2">
              <TextSelect className="h-3.5 w-3.5" aria-hidden="true" />
              {m.terminal.selectAll}
            </span>
          </button>

          <button
            type="button"
            role="menuitem"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              setContextMenu(null);
              onOpenSearchRef.current();
            }}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)]"
          >
            <span className="inline-flex items-center gap-2">
              <Search className="h-3.5 w-3.5" aria-hidden="true" />
              {m.terminal.find}
            </span>
            <kbd className="font-mono-dev text-[10px] text-[var(--dp-fg-muted)]">
              Ctrl+F
            </kbd>
          </button>

          <button
            type="button"
            role="menuitem"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              setContextMenu(null);
              onExportCurrentRef.current();
            }}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)]"
          >
            <span className="inline-flex items-center gap-2">
              <Download className="h-3.5 w-3.5" aria-hidden="true" />
              {m.terminal.exportLog}
            </span>
          </button>

          <div
            role="separator"
            className="my-1 border-t border-[var(--dp-border)]"
          />

          <button
            type="button"
            role="menuitem"
            onMouseDown={(e) => e.preventDefault()}
            onClick={handleMenuClear}
            className="flex w-full cursor-pointer items-center justify-between px-3 py-1.5 text-left transition-colors hover:bg-[var(--dp-surface-hover)]"
          >
            <span className="inline-flex items-center gap-2">
              <Eraser className="h-3.5 w-3.5" aria-hidden="true" />
              {m.terminal.clear}
            </span>
          </button>
        </div>
      )}
    </div>
  );
}
