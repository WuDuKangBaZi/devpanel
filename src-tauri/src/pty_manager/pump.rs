use std::io::Read;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

pub(super) const SLOTS: usize = 32;
const BLOCK: usize = 4096;
const BATCH: usize = 32 * 1024;
const INTERVAL: Duration = Duration::from_millis(16);

pub(super) fn read_blocks(
    mut reader: impl Read,
    tx: mpsc::SyncSender<Vec<u8>>,
    mut report: impl FnMut(u64),
) {
    let mut buf = [0; BLOCK];
    let mut full = 0u64;
    loop {
        let size = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        match tx.try_send(buf[..size].to_vec()) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => break,
            Err(mpsc::TrySendError::Full(bytes)) => {
                full += 1;
                if full.is_power_of_two() {
                    report(full);
                }
                // 只有读线程等待容量。接收端退出后阻塞的 send 会立即返回。
                if tx.send(bytes).is_err() {
                    break;
                }
            }
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Escape {
    #[default]
    Ground,
    Start,
    Csi,
    String,
    StringEnd,
}

impl Escape {
    fn accept(&mut self, byte: u8) {
        use Escape::*;
        *self = match (*self, byte) {
            (StringEnd, b'\\') | (String | StringEnd, 7) => Ground,
            (String | StringEnd, 27) => StringEnd,
            (String | StringEnd, _) => String,
            (_, 27) => Start,
            (Start, b'[') => Csi,
            (Start, b']' | b'P' | b'_' | b'^' | b'X') => String,
            (Start, 0x20..=0x2f) => Start,
            (Csi, 0x20..=0x3f) => Csi,
            _ => Ground,
        };
    }
}

// 不做有损字符转换。保留跨批次的 UTF-8、CSI、OSC 尾部，异常长序列交给 xterm 流式解析。
fn boundary(bytes: &[u8]) -> usize {
    let mut escape = Escape::Ground;
    let mut safe = 0;
    let mut remaining = 0;
    for (i, &b) in bytes.iter().enumerate() {
        escape.accept(b);
        remaining = match b {
            0xc2..=0xdf => 1usize,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            0x80..=0xbf if remaining > 0 => remaining - 1,
            _ => 0,
        };
        if escape == Escape::Ground && remaining == 0 {
            safe = i + 1;
        }
    }
    if bytes.len() - safe > BLOCK {
        bytes.len()
    } else {
        safe
    }
}

pub(super) fn trim_prefix(buf: &mut std::collections::VecDeque<u8>, count: usize) {
    let mut escape = Escape::Ground;
    for byte in buf.drain(..count) {
        escape.accept(byte);
    }
    while escape != Escape::Ground {
        let Some(byte) = buf.pop_front() else { break };
        escape.accept(byte);
    }
}

pub(super) fn flush_blocks(
    rx: mpsc::Receiver<Vec<u8>>,
    finished: Arc<AtomicBool>,
    mut emit: impl FnMut(&mut Vec<u8>) -> bool,
) {
    let mut batch = Vec::with_capacity(BATCH + BLOCK * 2);
    loop {
        // 空闲时睡眠，进程退出由等待线程主动唤醒；此后只等尾部输出。
        let first = if finished.load(Ordering::Acquire) {
            rx.recv_timeout(Duration::from_millis(40)).ok()
        } else {
            rx.recv().ok()
        };
        let Some(first) = first else { break };
        batch.extend(first);
        let deadline = Instant::now() + INTERVAL;
        while batch.len() < BATCH {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok(block) = rx.recv_timeout(left) else {
                break;
            };
            batch.extend(block);
        }
        let tail = batch.split_off(boundary(&batch));
        if !batch.is_empty() && !emit(&mut batch) {
            return;
        }
        batch.clear();
        batch.extend(tail);
    }
    if !batch.is_empty() {
        emit(&mut batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::thread;

    #[test]
    fn full_queue_drains_in_order() {
        let input = "中文\x1b[32mdata\x1b[0m".repeat(65536).into_bytes();
        let source = input.clone();
        let (tx, rx) = mpsc::sync_channel(SLOTS);
        let count = Arc::new(AtomicU64::new(0));
        let events = count.clone();
        let (ready, full) = mpsc::channel();
        let producer = thread::spawn(move || {
            read_blocks(&source[..], tx, |n| {
                if n == 1 {
                    ready.send(()).unwrap();
                }
                events.store(n, Ordering::Relaxed);
            })
        });
        full.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut output = Vec::new();
        flush_blocks(rx, Arc::default(), |batch| {
            assert!(batch.len() <= BATCH + 2 * BLOCK);
            assert!(std::str::from_utf8(batch).is_ok());
            output.extend_from_slice(batch);
            true
        });
        producer.join().unwrap();
        assert!(count.load(Ordering::Relaxed) > 0);
        assert_eq!(input.len(), output.len());
        assert!(input == output);
    }

    #[test]
    fn receiver_shutdown_releases_blocked_reader() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (ready, full) = mpsc::channel();
        let worker =
            thread::spawn(move || read_blocks(std::io::repeat(1), tx, |_| ready.send(()).unwrap()));
        full.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(rx);
        worker.join().unwrap();
    }

    #[test]
    fn retains_incomplete_escape_and_utf8() {
        for suffix in [&b"\x1b[31"[..], b"\x1b]0;title\x1b", b"\xe4\xb8"] {
            assert_eq!(boundary(&[&b"ok"[..], suffix].concat()), 2);
        }
        assert_eq!(boundary(b"ok\x1b[31m"), 7);
    }
}
