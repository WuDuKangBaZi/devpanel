import type { RefObject } from "react";
import {
  CaseSensitive,
  ChevronDown,
  ChevronUp,
  Regex,
  Search,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";

interface TerminalSearchBarProps {
  searchInputRef: RefObject<HTMLInputElement | null>;
  searchQuery: string;
  onChangeQuery: (value: string) => void;
  searchCaseSensitive: boolean;
  onToggleCaseSensitive: () => void;
  searchRegex: boolean;
  onToggleRegex: () => void;
  searchMatchInfo: { index: number; count: number } | null;
  onStep: (direction: "next" | "prev") => void;
  onClose: () => void;
  focusRingClass: string;
}

export function TerminalSearchBar({
  searchInputRef,
  searchQuery,
  onChangeQuery,
  searchCaseSensitive,
  onToggleCaseSensitive,
  searchRegex,
  onToggleRegex,
  searchMatchInfo,
  onStep,
  onClose,
  focusRingClass,
}: TerminalSearchBarProps) {
  const { m } = useI18n();

  return (
    <div
      style={{ boxShadow: "var(--dp-shadow)" }}
      className="absolute top-3 right-5 z-30 flex items-center gap-1 rounded-lg border border-[var(--dp-border-strong)] bg-[var(--dp-modal)] px-2 py-1.5 text-xs text-[var(--dp-fg)]"
    >
      <Search
        className="h-3.5 w-3.5 shrink-0 text-[var(--dp-fg-muted)]"
        aria-hidden="true"
      />
      <input
        ref={searchInputRef}
        type="text"
        value={searchQuery}
        onChange={(e) => onChangeQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            onClose();
          } else if (e.key === "Enter") {
            e.preventDefault();
            if (e.nativeEvent.isComposing || e.keyCode === 229) return;
            onStep(e.shiftKey ? "prev" : "next");
          }
        }}
        placeholder={m.terminal.findPlaceholder}
        aria-label={m.terminal.findInputAria}
        className="w-40 bg-transparent px-1 text-xs text-[var(--dp-fg)] placeholder-[var(--dp-fg-muted)] focus:outline-none"
      />

      {searchQuery && searchMatchInfo && (
        <span className="min-w-9 text-center font-mono-dev text-[10px] tabular-nums text-[var(--dp-fg-muted)]">
          {searchMatchInfo.count > 0
            ? `${searchMatchInfo.index + 1}/${searchMatchInfo.count}`
            : "0/0"}
        </span>
      )}

      <button
        type="button"
        aria-pressed={searchCaseSensitive}
        onClick={onToggleCaseSensitive}
        title={m.terminal.matchCase}
        aria-label={m.terminal.matchCase}
        className={`cursor-pointer rounded p-1 transition-colors ${
          searchCaseSensitive
            ? "bg-[var(--dp-info-soft)] text-[var(--dp-info-text)]"
            : "text-[var(--dp-fg-muted)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)]"
        } ${focusRingClass}`}
      >
        <CaseSensitive className="h-3.5 w-3.5" aria-hidden="true" />
      </button>

      <button
        type="button"
        aria-pressed={searchRegex}
        onClick={onToggleRegex}
        title={m.terminal.useRegex}
        aria-label={m.terminal.useRegex}
        className={`cursor-pointer rounded p-1 transition-colors ${
          searchRegex
            ? "bg-[var(--dp-info-soft)] text-[var(--dp-info-text)]"
            : "text-[var(--dp-fg-muted)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)]"
        } ${focusRingClass}`}
      >
        <Regex className="h-3.5 w-3.5" aria-hidden="true" />
      </button>

      <button
        type="button"
        disabled={!searchQuery}
        onClick={() => onStep("prev")}
        title={m.terminal.prevMatchTitle}
        aria-label={m.terminal.prevMatchAria}
        className={`cursor-pointer rounded p-1 text-[var(--dp-fg-secondary)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] disabled:opacity-40 ${focusRingClass}`}
      >
        <ChevronUp className="h-3.5 w-3.5" aria-hidden="true" />
      </button>

      <button
        type="button"
        disabled={!searchQuery}
        onClick={() => onStep("next")}
        title={m.terminal.nextMatchTitle}
        aria-label={m.terminal.nextMatchAria}
        className={`cursor-pointer rounded p-1 text-[var(--dp-fg-secondary)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] disabled:opacity-40 ${focusRingClass}`}
      >
        <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
      </button>

      <button
        type="button"
        onClick={onClose}
        title={m.terminal.closeFindTitle}
        aria-label={m.terminal.closeFindAria}
        className={`cursor-pointer rounded p-1 text-[var(--dp-fg-muted)] hover:bg-[var(--dp-surface-hover)] hover:text-[var(--dp-fg)] ${focusRingClass}`}
      >
        <X className="h-3.5 w-3.5" aria-hidden="true" />
      </button>
    </div>
  );
}
