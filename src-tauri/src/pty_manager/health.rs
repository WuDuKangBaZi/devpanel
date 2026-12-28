use super::*;
use crate::config::HealthCheck;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};

#[derive(Clone, Serialize)]
pub struct Readiness {
    pub run: u64,
    pub health: Option<HealthCheck>,
    pub phase: &'static str,
    pub reason: Option<String>,
}

pub(super) struct Probe {
    state: Mutex<Readiness>,
    matched: AtomicBool,
    worker: std::sync::OnceLock<thread::Thread>,
    deadline: Instant,
}

impl Probe {
    pub(super) fn start(run: u64, check: HealthCheck) -> Arc<Self> {
        let probe = Arc::new(Self {
            state: Mutex::new(Readiness {
                run,
                health: Some(check.clone()),
                phase: "waiting",
                reason: None,
            }),
            worker: std::sync::OnceLock::new(),
            matched: AtomicBool::new(check.keyword.is_none()),
            deadline: Instant::now() + Duration::from_millis(check.timeout_ms),
        });
        // 线程只持有弱引用，旧轮次结束后无法修改新会话。
        let weak = Arc::downgrade(&probe);
        thread::spawn(move || {
            while let Some(probe) = weak.upgrade() {
                probe.worker.get_or_init(thread::current);
                let deadline = probe.deadline;
                if Instant::now() >= deadline {
                    probe.state.lock().unwrap().phase = "timeout";
                    break;
                }
                let result = probe.check(&check);
                let mut state = probe.state.lock().unwrap();
                if Instant::now() >= deadline {
                    state.phase = "timeout";
                    if result.is_err() {
                        state.reason = result.err();
                    }
                    break;
                }
                state.reason = result.err();
                if state.reason.is_none() {
                    state.phase = "ready";
                    break;
                }
                drop(state);
                drop(probe);
                thread::park_timeout(
                    Duration::from_millis(check.interval_ms)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
        });
        probe
    }

    fn check(&self, check: &HealthCheck) -> Result<(), String> {
        if !self.matched.load(Ordering::Acquire) {
            return Err(i18n::tr("未匹配日志关键字", "Log keyword missing").into());
        }
        if let Some(port) = check.tcp
            && !is_local_port_in_use(port)
        {
            return Err(format!(
                "TCP {port} · {}",
                i18n::tr("无法连接", "Unreachable")
            ));
        }
        if let Some(port) = check.http {
            http(port, check, self.deadline)?;
        }
        Ok(())
    }

    pub(super) fn observe(&self, keyword: &[u8], tail: &mut Vec<u8>, batch: &[u8]) {
        if self.matched.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
            return;
        }
        // 仅保留匹配所需的跨块后缀，不扫描历史记录或 DevPanel 提示。
        tail.extend_from_slice(batch);
        if tail.windows(keyword.len()).any(|s| s == keyword) {
            self.matched.store(true, Ordering::Release);
        }
        tail.drain(..tail.len().saturating_sub(keyword.len() - 1));
        if self.matched.load(Ordering::Acquire) {
            // 避免日志在最后一次轮询后到达时被误报超时。
            if let Some(worker) = self.worker.get() {
                worker.unpark();
            }
        }
    }
}

impl PtyManager {
    pub fn readiness(&self) -> HashMap<String, Readiness> {
        self.sessions
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(key, entry)| {
                let SessionEntry::Active(s) = entry else {
                    return None;
                };
                if s.status != ProjectStatus::Running || s.process_done.load(Ordering::Acquire) {
                    return None;
                }
                let state = match &s.probe {
                    Some(probe) => probe.state.lock().unwrap().clone(),
                    None => Readiness {
                        run: s.session_id,
                        health: None,
                        phase: "ready",
                        reason: None,
                    },
                };
                Some((key.clone(), state))
            })
            .collect()
    }
}

// 固定连接回环地址，不解析外部域名、不跟随重定向，也不使用环境代理。
fn http(port: u16, check: &HealthCheck, deadline: Instant) -> Result<(), String> {
    let end = deadline.min(Instant::now() + Duration::from_secs(2));
    let remaining = || end.saturating_duration_since(Instant::now());
    let mut stream = [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ]
    .iter()
    .find_map(|addr| {
        TcpStream::connect_timeout(addr, remaining().min(Duration::from_millis(200))).ok()
    })
    .ok_or_else(|| format!("HTTP {port} · {}", i18n::tr("无法连接", "Unreachable")))?;
    let io_error = |e: std::io::Error| format!("HTTP {port} · {e}");
    stream
        .set_write_timeout(Some(remaining()))
        .map_err(io_error)?;
    let path = check.path.as_deref().unwrap_or("/");
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
    )
    .map_err(io_error)?;
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    let mut body = None;
    let mut size = None;
    while bytes.len() < 65536 && !remaining().is_zero() {
        stream
            .set_read_timeout(Some(remaining()))
            .map_err(io_error)?;
        let n = stream.read(&mut buf).map_err(io_error)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if body.is_none()
            && let Some(i) = bytes.windows(4).position(|s| s == b"\r\n\r\n")
        {
            let headers = String::from_utf8_lossy(&bytes[..i]);
            let mut fields = headers.split_ascii_whitespace();
            let version = fields.next().unwrap_or_default();
            let code = fields
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            let expected = check.status.unwrap_or(200);
            if !version.starts_with("HTTP/") || code != expected {
                return Err(format!("HTTP {code} ≠ {expected}"));
            }
            if check.contains.as_deref().unwrap_or_default().is_empty() {
                return Ok(());
            }
            body = Some(i + 4);
            size = headers.lines().find_map(|s| {
                let (k, v) = s.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            });
        }
        if let Some(offset) = body {
            let text = &bytes[offset..];
            if String::from_utf8_lossy(text).contains(check.contains.as_deref().unwrap()) {
                return Ok(());
            }
            if size.is_some_and(|n| text.len() >= n) {
                break;
            }
        }
    }
    Err(i18n::tr(
        "HTTP 响应无效或正文不匹配",
        "Invalid HTTP response or body mismatch",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn config() -> HealthCheck {
        serde_json::from_str(r#"{"timeoutMs":800,"intervalMs":100,"keyword":"就绪"}"#).unwrap()
    }

    #[test]
    fn stage3_keyword_timeout_and_late_output() {
        let mut c = config();
        c.timeout_ms = 120;
        let p = Probe::start(1, c);
        for _ in 0..40 {
            if p.state.lock().unwrap().phase == "timeout" {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        p.observe(b"late", &mut Vec::new(), b"late");
        let state = p.state.lock().unwrap();
        assert_eq!(state.phase, "timeout");
        assert!(state.reason.is_some());
        assert!(!p.matched.load(Ordering::Acquire));
    }

    #[test]
    fn stage3_log_split_is_private_to_run() {
        let first = Probe::start(1, config());
        let next = Probe::start(2, config());
        let mut tail = Vec::new();
        for part in "已就绪".as_bytes().chunks(2) {
            first.observe("就绪".as_bytes(), &mut tail, part);
        }
        assert!(first.check(&config()).is_ok());
        assert!(next.check(&config()).is_err());
    }

    #[test]
    fn stage3_tcp_http_status_and_body() {
        let db = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = config();
        c.tcp = Some(db.local_addr().unwrap().port());
        c.http = Some(api.local_addr().unwrap().port());
        c.path = Some("/ready".into());
        c.contains = Some("ok".into());
        c.keyword = None;
        let server = thread::spawn(move || {
            for (code, body) in [(503, "ok"), (200, "no"), (200, "ok")] {
                let (mut s, _) = api.accept().unwrap();
                let mut data = Vec::new();
                s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                while !data.ends_with(b"\r\n\r\n") {
                    let mut buf = [0; 512];
                    let n = s.read(&mut buf).unwrap();
                    assert!(n > 0);
                    data.extend_from_slice(&buf[..n]);
                }
                assert!(data.starts_with(b"GET /ready "));
                write!(
                    s,
                    "HTTP/1.0 {code} Test\r\nX-Test: ok\r\nContent-Length: 2\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        let probe = Probe::start(1, c);
        for _ in 0..80 {
            if probe.state.lock().unwrap().phase != "waiting" {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(probe.state.lock().unwrap().phase, "ready");
        server.join().unwrap();
    }
}
