export function recentTerminals(previous: string[], valid: Set<string>, active: string | null) {
  const next = previous.filter(id => valid.has(id) && id !== active);
  if (active && valid.has(active)) next.push(active);
  const kept = next.slice(-4);
  return kept.length === previous.length && kept.every((key, i) => key === previous[i])
    ? previous : kept;
}

interface Chunk { seq: number; bytes: Uint8Array; at?: number; marks?: [number, number][] }

export function attachStream(
  cursor: { current: number },
  subscribe: (cb: (data: Chunk) => void) => () => void,
  history: (since: number) => Promise<Chunk>,
  write: (bytes: Uint8Array, at?: number) => void,
  reset: () => void,
  timestamps = false
) {
  let closed = false;
  let loading = true;
  let pending: Chunk[] = [];
  let queued = 0;
  let rebuild = false;
  let retry: ReturnType<typeof setTimeout> | undefined;

  // seq 是末尾字节位置，历史与实时分块可能只有一部分重叠。
  function append(chunk: Chunk) {
    if (chunk.seq <= cursor.current) return;
    const start = chunk.seq - chunk.bytes.length;
    if (start > cursor.current) {
      if (retry) rebuild = true;
      reset();
    }
    const tail = chunk.bytes.subarray(Math.max(0, cursor.current - start));
    let offset = 0;
    if (timestamps && chunk.marks) {
      for (const [seq, at] of chunk.marks) {
        const end = seq - (chunk.seq - tail.length);
        if (end <= offset || end > tail.length) continue;
        write(tail.subarray(offset, end), at);
        offset = end;
      }
    }
    if (tail.length > offset) write(tail.subarray(offset), chunk.at);
    cursor.current = chunk.seq;
  }

  async function sync() {
    loading = true;
    try {
      const snapshot = await history(rebuild ? 0 : cursor.current);
      if (closed) return;
      if (rebuild || snapshot.seq < cursor.current) {
        rebuild = false;
        if (snapshot.seq <= snapshot.bytes.length) reset();
        cursor.current = 0;
      }
      append(snapshot);
    } catch {
      if (closed) return;
      // 临时 IPC 错误不能吞掉等待中的实时输出。
      retry = setTimeout(() => { retry = undefined; void sync(); }, 1000);
    }
    loading = false;
    pending.sort((a, b) => a.seq - b.seq);
    for (const chunk of pending) append(chunk);
    pending = [];
    queued = 0;
  }

  const unsubscribe = subscribe(chunk => {
    if (closed) return;
    if (!loading && !retry && chunk.seq - chunk.bytes.length > cursor.current) void sync();
    if (!loading) return append(chunk);
    pending.push(chunk);
    queued += chunk.bytes.length;
    while (queued > 256 * 1024 || pending.length > 256) {
      queued -= pending.shift()!.bytes.length;
    }
  });
  void sync();
  return () => {
    if (closed) return;
    closed = true;
    clearTimeout(retry);
    pending = [];
    unsubscribe();
  };
}
