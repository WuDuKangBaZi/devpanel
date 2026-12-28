export function scopedKey(space: string, key: string) {
  return space === "default" ? key : "::w:" + space + "::" + key;
}

export function localKey(space: string, key: string) {
  if (space === "default") return key.startsWith("::w:") ? null : key;
  const prefix = scopedKey(space, "");
  return key.startsWith(prefix) ? key.slice(prefix.length) : null;
}

export function scopedRecord<T>(space: string, record: Record<string, T>) {
  return Object.fromEntries(Object.entries(record).flatMap(([key, value]) => {
    const id = localKey(space, key);
    return id === null ? [] : [[id, value]];
  })) as Record<string, T>;
}
