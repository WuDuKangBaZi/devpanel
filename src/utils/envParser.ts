export interface ParsedEnvEntry {
  key: string;
  value: string;
}

const VALID_ENV_KEY_RE = /^[A-Za-z_][A-Za-z0-9_.-]*$/;

function startsWithValidAssignment(segment: string): boolean {
  const trimmed = segment.trim();
  if (!trimmed || trimmed.startsWith("#")) {
    return false;
  }
  const withoutExport = trimmed.replace(/^export\s+/, "");
  let eqIdx = -1;
  for (let i = 0; i < withoutExport.length; i += 1) {
    if (
      withoutExport[i] === "\\" &&
      i + 1 < withoutExport.length &&
      withoutExport[i + 1] === "="
    ) {
      i += 1;
      continue;
    }
    if (withoutExport[i] === "=") {
      eqIdx = i;
      break;
    }
  }
  if (eqIdx <= 0) {
    return false;
  }
  const key = withoutExport.slice(0, eqIdx).trim();
  return VALID_ENV_KEY_RE.test(key);
}

function splitSemicolonSegments(line: string): string[] {
  const rawSegments: string[] = [];
  let current = "";
  let quote: '"' | "'" | null = null;
  let seenEquals = false;
  let seenValueNonSpace = false;

  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];

    if (quote === '"') {
      if (
        ch === "\\" &&
        i + 1 < line.length &&
        (line[i + 1] === '"' || line[i + 1] === "\\")
      ) {
        current += ch + line[i + 1];
        i += 1;
        continue;
      }
      if (ch === '"') {
        quote = null;
      }
      current += ch;
      continue;
    }

    if (quote === "'") {
      if (ch === "'") {
        quote = null;
      }
      current += ch;
      continue;
    }

    if (ch === "\\" && i + 1 < line.length && line[i + 1] === ";") {
      current += "\\;";
      i += 1;
      continue;
    }

    if (ch === ";") {
      rawSegments.push(current);
      current = "";
      seenEquals = false;
      seenValueNonSpace = false;
      continue;
    }

    if (!seenEquals) {
      if (ch === "=") {
        seenEquals = true;
      }
      current += ch;
      continue;
    }

    if (!seenValueNonSpace) {
      if (!/\s/.test(ch)) {
        seenValueNonSpace = true;
        if (ch === '"' || ch === "'") {
          quote = ch;
        }
      }
      current += ch;
      continue;
    }

    current += ch;
  }

  rawSegments.push(current);

  const merged: string[] = [];
  for (const segment of rawSegments) {
    if (!segment.trim()) {
      continue;
    }
    if (startsWithValidAssignment(segment)) {
      merged.push(segment);
    } else if (merged.length > 0) {
      merged[merged.length - 1] += `;${segment}`;
    }
  }

  return merged;
}

export function formatEnvText(env: Record<string, string>): string {
  return Object.entries(env).map(([key, value]) => {
    if (!VALID_ENV_KEY_RE.test(key)) throw new Error("无效的环境变量名");
    const encoded = /[\s#;"'\\]/.test(value)
      ? '"' + value.replace(/["\\]/g, "\\$&") + '"'
      : value;
    return key + "=" + encoded;
  }).join("\n");
}

// 仅在引号跨行时拼接，避免把值里的 KEY=... 解析成另一条变量。
function* envLines(raw: string) {
  const lines = raw.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    let line = lines[i];
    if (/^\s*(?:export\s+)?[\w.-]+\s*=\s*"(?:[^"\\]|\\.)*$/.test(line)) {
      while (i + 1 < lines.length) {
        const part = lines[++i];
        line += "\n" + part;
        if (/^(?:[^"\\]|\\.)*"/.test(part)) break;
      }
    }
    yield line;
  }
}

/**
 * Parse pasted environment variables from `.env` lines or `;`-delimited text
 * (such as JetBrains/IDEA environment variable fields).
 */
export function parseEnvText(raw: string): ParsedEnvEntry[] {
  const entries: ParsedEnvEntry[] = [];

  for (const line of envLines(raw)) {
    const lineTrimmed = line.trim();
    if (!lineTrimmed || lineTrimmed.startsWith("#")) {
      continue;
    }

    for (const segment of splitSemicolonSegments(line)) {
      const trimmed = segment.trim();
      if (!trimmed || trimmed.startsWith("#")) {
        continue;
      }
      const normalized = trimmed.replace(/^export\s+/, "");
      const eqIdx = normalized.indexOf("=");
      if (eqIdx <= 0) {
        continue;
      }
      const key = normalized.slice(0, eqIdx).trim();
      if (!key) {
        continue;
      }

      let val = normalized.slice(eqIdx + 1).trim();
      if (val.length >= 2 && val.startsWith('"') && val.endsWith('"')) {
        val = val.slice(1, -1).replace(/\\(["\\])/g, "$1");
      } else if (val.length >= 2 && val.startsWith("'") && val.endsWith("'")) {
        val = val.slice(1, -1);
      } else {
        val = val.replace(/\\([;=])/g, "$1");
      }

      entries.push({ key, value: val });
    }
  }

  return entries;
}
