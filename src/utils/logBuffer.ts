interface Line { at: number; source: string; text: string; order: number }
interface Source {
  decoder: TextDecoder;
  partial?: Line;
  repaint?: { lines: string[]; next: number };
}

function clean(text: string) {
  return text.replace(/\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*(?:\x07|$))/g, "")
    .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "");
}

export class LogBuffer {
  private sources = new Map<string, Source>();
  private completed: Line[] = [];
  private order = 0;
  private limit: number;
  dropped = 0;

  constructor(limit = 1500) { this.limit = limit; }

  remove(source: string) {
    this.sources.delete(source);
    this.completed = this.completed.filter(line => line.source !== source);
  }

  append(source: string, bytes: Uint8Array, at = Date.now()) {
    const stream: Source = this.sources.get(source) ?? { decoder: new TextDecoder() };
    this.sources.set(source, stream);
    const text = (stream.partial?.text ?? "") + stream.decoder.decode(bytes, { stream: true });
    const lines = text.split(/\r\n?|\n/);
    const tail = lines.pop()!;
    const make = (text: string) => ({ source, at, order: ++this.order, text: text.length > 2048 ? "…" + text.slice(-2047) : text });
    stream.partial = tail ? make(tail) : undefined;
    for (const line of lines) {
      const value = clean(line);
      // ConPTY 调整尺寸后隐藏光标并回到左上角，逐行重画可见区域。
      // 只跳过带擦除指令、与该来源既有记录顺序一致的重绘行。
      if (/\x1b\[\?25l(?:\x1b\[8;\d+;\d+t)?\x1b\[H/.test(line)) {
        const previous = this.completed.filter(row => row.source === source).map(row => row.text);
        stream.repaint = { lines: previous, next: previous.indexOf(value) };
      }
      if (stream.repaint) {
        const replay = stream.repaint;
        const cursorShown = line.lastIndexOf("\x1b[?25h") > line.lastIndexOf("\x1b[?25l");
        if (line.endsWith("\x1b[K") && !cursorShown && replay.lines[replay.next] === value) {
          replay.next++;
          if (replay.next === replay.lines.length) stream.repaint = undefined;
          continue;
        }
        stream.repaint = undefined;
      }
      if (value) this.completed.push(make(value));
    }
    if (this.completed.length > this.limit) {
      this.completed.sort(compare);
      this.dropped += this.completed.length - this.limit;
      this.completed.splice(0, this.completed.length - this.limit);
    }
  }

  lines() {
    const result = this.completed.slice();
    for (const { partial } of this.sources.values()) {
      if (partial) {
        const text = clean(partial.text);
        if (text) result.push({ ...partial, text });
      }
    }
    return result.sort(compare).slice(-this.limit);
  }
}

function compare(a: Line, b: Line) { return a.at - b.at || a.order - b.order; }
